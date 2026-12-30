//! Issue #4235: Cloak and Dagger, Entwined — plural "leave the battlefield"
//! duration parsing, per-slot targeting, and heterogeneous exile choice.
//!
//! Oracle text (Marvel Spider-Man set MSH, read from `client/public/card-data.json`):
//!   "Deathtouch, lifelink
//!    When Cloak and Dagger enter, choose target opponent and up to one target
//!    creature they control. They reveal their hand. You may exile a nonland
//!    card from their hand or the chosen creature until Cloak and Dagger leave
//!    the battlefield."
//!
//! Three findings, matching the maintainer review on PR #5871:
//!
//! 1. THE ORIGINAL BUG: `parse_until_body` (the "until X leaves the
//!    battlefield" duration combinator in `parser/oracle_nom/duration.rs`)
//!    only matched the singular verb form "leaves the battlefield". A card
//!    whose own name is a plural subject ("Cloak and Dagger") prints plural
//!    agreement — "until Cloak and Dagger leave the battlefield" — which
//!    never matched, so the exile's `duration` silently stayed `None` and no
//!    `ExileLinkKind::UntilSourceLeaves` link was created. Fixed by accepting
//!    both verb forms (CR 611.2a).
//!
//! 2. THE INTERACTIVE-PATH GAP (review blocker 1): the duration was ALSO
//!    dropped whenever the exile had more than one eligible candidate —
//!    `WaitingFor::EffectZoneChoice` carried no `duration` field, so the
//!    resume authority (`engine_resolution_choices.rs`) reconstructed
//!    `ChangeZoneIterationCtx` with `duration: None`. Fixed by carrying the
//!    duration across the round-trip; the two-candidate runtime test below
//!    proves the chosen card's exile link survives an interactive selection
//!    and the card returns when the source leaves.
//!
//! 3. The full printed sentence now uses two independent target slots: an
//!    exact-one opponent and an up-to-one creature that opponent controls.
//!    The reveal binds slot 0, and one optional zone choice unions a nonland
//!    card in that opponent's hand with the chosen creature in slot 1.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityDefinition, ControllerRef, Duration, Effect, FilterProp, MultiTargetSpec, QuantityExpr,
    TargetFilter, TargetRef, TypeFilter,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, ExileLinkKind, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{Keyword, ProtectionTarget};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// Cloak and Dagger's full, real printed text.
const CLOAK_AND_DAGGER_FULL: &str = "Deathtouch, lifelink\n\
When Cloak and Dagger enter, choose target opponent and up to one target creature they control. \
They reveal their hand. You may exile a nonland card from their hand or the chosen creature \
until Cloak and Dagger leave the battlefield.";

/// The SUPPORTED single-referent subset of the same idiom, with the same
/// plural-name verb agreement ("Cloak and Dagger ... leave"): no "chosen
/// creature" alternative, no secondary creature target. This is the shape the
/// duration fix and the interactive carry-through are exercised against.
const CLOAK_AND_DAGGER_SUPPORTED_SUBSET: &str = "Deathtouch, lifelink\n\
When Cloak and Dagger enter, target opponent reveals their hand. You may exile a nonland \
card from their hand until Cloak and Dagger leave the battlefield.";

/// AST-shape regression for the plural-verb duration fix: on the supported
/// subset, the exile sub-ability must carry `Duration::UntilHostLeavesPlay`,
/// not silently drop to `None`.
#[test]
fn plural_leave_duration_parses_on_supported_subset() {
    let parsed = parse_oracle_text(
        CLOAK_AND_DAGGER_SUPPORTED_SUBSET,
        "Cloak and Dagger, Entwined",
        &[],
        &[],
        &[],
    );
    let etb = parsed
        .triggers
        .iter()
        .find(|t| t.mode == TriggerMode::ChangesZone)
        .expect("ETB trigger");
    let execute = etb.execute.as_ref().expect("trigger.execute");

    let mut cursor = Some(execute.as_ref());
    let mut found_duration = None;
    while let Some(def) = cursor {
        if let Effect::ChangeZone {
            destination: Zone::Exile,
            ..
        } = def.effect.as_ref()
        {
            found_duration = Some(def.duration.clone());
            break;
        }
        cursor = def.sub_ability.as_deref();
    }

    assert_eq!(
        found_duration,
        Some(Some(Duration::UntilHostLeavesPlay)),
        "expected the hand-exile sub-ability to carry Duration::UntilHostLeavesPlay \
         (plural 'leave the battlefield' must parse like the singular form)"
    );
}

/// CR 115.1d + CR 608.2c: the full Oracle text preserves both independently
/// announced target slots and both exile alternatives without an unsupported
/// node or a broad immediate-parent anaphor.
#[test]
fn full_card_has_exact_target_slots_reveal_binding_and_exile_union() {
    let parsed = parse_oracle_text(
        CLOAK_AND_DAGGER_FULL,
        "Cloak and Dagger, Entwined",
        &[],
        &[],
        &[],
    );

    let execute = parsed
        .triggers
        .iter()
        .find(|t| t.mode == TriggerMode::ChangesZone)
        .and_then(|t| t.execute.as_deref())
        .expect("ETB execute");
    assert!(matches!(
        execute.effect.as_ref(),
        Effect::TargetOnly {
            target: TargetFilter::Typed(tf)
        } if tf.controller == Some(ControllerRef::Opponent)
    ));
    assert_eq!(
        execute.multi_target,
        Some(MultiTargetSpec::exact(QuantityExpr::Fixed { value: 1 }))
    );
    let creature = execute.sub_ability.as_deref().expect("creature slot");
    assert!(matches!(
        creature.effect.as_ref(),
        Effect::TargetOnly {
            target: TargetFilter::Typed(tf)
        } if tf.type_filters.contains(&TypeFilter::Creature)
            && tf.controller == Some(ControllerRef::TargetOpponent)
    ));
    assert_eq!(
        creature.multi_target,
        Some(MultiTargetSpec::up_to(QuantityExpr::Fixed { value: 1 }))
    );
    let reveal = creature.sub_ability.as_deref().expect("reveal");
    assert!(matches!(
        reveal.effect.as_ref(),
        Effect::RevealHand {
            target: TargetFilter::ParentTargetSlot { index: 0 },
            ..
        }
    ));
    let exile = reveal.sub_ability.as_deref().expect("exile");
    let Effect::ChangeZone {
        origin: None,
        destination: Zone::Exile,
        target: TargetFilter::Or { filters },
        ..
    } = exile.effect.as_ref()
    else {
        panic!("expected heterogeneous exile union, got {:?}", exile.effect);
    };
    assert_eq!(exile.duration, Some(Duration::UntilHostLeavesPlay));
    assert!(exile.optional);
    assert!(filters.iter().any(|filter| matches!(
        filter,
        TargetFilter::Typed(tf)
            if tf.controller == Some(ControllerRef::TargetOpponent)
                && tf.properties.contains(&FilterProp::InZone { zone: Zone::Hand })
    )));
    assert!(filters.iter().any(|filter| matches!(
        filter,
        TargetFilter::And { filters }
            if filters.contains(&TargetFilter::ParentTargetSlot { index: 1 })
    )));

    fn assert_no_unimplemented(def: &engine::types::ability::AbilityDefinition) {
        assert!(!matches!(def.effect.as_ref(), Effect::Unimplemented { .. }));
        if let Some(sub) = def.sub_ability.as_deref() {
            assert_no_unimplemented(sub);
        }
        if let Some(other) = def.else_ability.as_deref() {
            assert_no_unimplemented(other);
        }
    }
    assert_no_unimplemented(execute);
}

fn zone_of(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

#[test]
fn full_card_can_decline_without_exiling_either_alternative() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cloak = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Cloak and Dagger, Entwined",
            2,
            2,
            CLOAK_AND_DAGGER_FULL,
        )
        .id();
    let prey = scenario.add_creature(P1, "Opponent Creature", 2, 2).id();
    let hand_card = scenario.add_card_to_hand(P1, "Opponent Spell");
    let mut runner = scenario.build();

    runner
        .cast(cloak)
        .target_player(P1)
        .target_object(prey)
        .decline_optional()
        .resolve();

    assert_eq!(zone_of(&runner, cloak), Zone::Battlefield);
    assert_eq!(zone_of(&runner, prey), Zone::Battlefield);
    assert_eq!(zone_of(&runner, hand_card), Zone::Hand);
    assert!(
        runner.state().public_revealed_cards.contains(&hand_card),
        "the chosen opponent's hand must be revealed through ParentTargetSlot 0"
    );
    assert!(runner.state().exile_links.is_empty());
}

#[test]
fn full_card_may_omit_creature_target_and_exile_only_opponents_nonland_hand_card() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cloak = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Cloak and Dagger, Entwined",
            2,
            2,
            CLOAK_AND_DAGGER_FULL,
        )
        .id();
    let pick = scenario.add_card_to_hand(P1, "Opponent Spell A");
    let keep = scenario.add_card_to_hand(P1, "Opponent Spell B");
    let land = scenario.add_land_to_hand(P1, "Opponent Land").id();
    let mut runner = scenario.build();

    runner
        .cast(cloak)
        .target_player(P1)
        .accept_optional()
        .effect_zone(&[pick])
        .resolve();

    assert_eq!(zone_of(&runner, pick), Zone::Exile);
    assert_eq!(zone_of(&runner, keep), Zone::Hand);
    assert_eq!(zone_of(&runner, land), Zone::Hand);
    assert!(runner.state().exile_links.iter().any(|link| {
        link.exiled_id == pick
            && link.source_id == cloak
            && link.kind
                == ExileLinkKind::UntilSourceLeaves {
                    return_zone: Zone::Hand,
                }
    }));
}

#[test]
fn full_card_can_choose_creature_and_returns_it_when_source_leaves() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let cloak = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Cloak and Dagger, Entwined",
            2,
            2,
            CLOAK_AND_DAGGER_FULL,
        )
        .id();
    let prey = scenario.add_creature(P1, "Opponent Creature", 2, 2).id();
    let hand_card = scenario.add_card_to_hand(P1, "Opponent Spell");
    let destroy = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();
    let mut runner = scenario.build();

    runner
        .cast(cloak)
        .target_player(P1)
        .target_object(prey)
        .accept_optional()
        .effect_zone(&[prey])
        .resolve();
    assert_eq!(zone_of(&runner, prey), Zone::Exile);
    assert_eq!(zone_of(&runner, hand_card), Zone::Hand);
    assert!(runner.state().exile_links.iter().any(|link| {
        link.exiled_id == prey
            && link.source_id == cloak
            && link.kind
                == ExileLinkKind::UntilSourceLeaves {
                    return_zone: Zone::Battlefield,
                }
    }));

    runner.cast(destroy).target_object(cloak).resolve();
    assert_eq!(zone_of(&runner, cloak), Zone::Graveyard);
    assert_eq!(zone_of(&runner, prey), Zone::Battlefield);
    assert!(!runner
        .state()
        .exile_links
        .iter()
        .any(|link| link.exiled_id == prey));
}

#[test]
fn until_source_leaves_does_not_begin_after_source_left_event() {
    use engine::game::effects::resolve_ability_chain;
    use engine::types::ability::{DurationEvent, ResolvedAbility, TargetFilter, TypedFilter};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario.add_creature(P0, "Departed Exiler", 2, 2).id();
    let candidate = scenario.add_card_to_hand(P1, "Opponent Spell");
    let mut runner = scenario.build();
    runner.state_mut().objects.get_mut(&source).unwrap().zone = Zone::Graveyard;

    let mut ability = ResolvedAbility::new(
        Effect::ChangeZone {
            actor: engine::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: Some(Zone::Hand),
            destination: Zone::Exile,
            target: TargetFilter::Typed(
                TypedFilter::card()
                    .controller(ControllerRef::Opponent)
                    .properties(vec![FilterProp::InZone { zone: Zone::Hand }]),
            ),
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: engine::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        },
        vec![],
        source,
        P0,
    );
    ability.duration = Some(Duration::UntilHostLeavesPlay);
    ability
        .context
        .duration_events
        .push(DurationEvent::SourceLeftBattlefield);

    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("expired duration must resolve as a no-op");
    assert_eq!(zone_of(&runner, candidate), Zone::Hand);
    assert!(!matches!(
        runner.state().waiting_for,
        WaitingFor::EffectZoneChoice { .. }
    ));
    assert!(runner.state().exile_links.is_empty());
}

/// Runtime regression for review blocker 1: TWO eligible nonland candidates
/// force the interactive `EffectZoneChoice` round-trip (a lone candidate
/// takes the single-candidate shortcut and skips it). The chosen card's
/// "until the source leaves the battlefield" exile link must survive that
/// round-trip, and the card must return to its owner's hand when the source
/// leaves the battlefield.
///
/// The bounded exile is also driven as a hand-built `ResolvedAbility` through the
/// production `resolve_ability_chain` -> `change_zone::resolve` ->
/// `WaitingFor::EffectZoneChoice` -> `engine_resolution_choices` resume
/// pipeline — the exact low-level authority the original review named — so the
/// duration carrier remains covered independently of the full-card E2E paths.
#[test]
fn interactive_two_candidate_exile_choice_preserves_until_leaves_link() {
    use engine::game::effects::resolve_ability_chain;
    use engine::types::ability::{Effect, ResolvedAbility, TargetFilter, TypeFilter, TypedFilter};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);

    let source = scenario.add_creature(P0, "Linked Exiler", 2, 2).id();

    // P1's hand: TWO nonland cards (both eligible -> a real interactive
    // choice) and one land (must stay excluded by the "nonland card" filter).
    let pick = scenario.add_card_to_hand(P1, "Opponent's Spell A");
    let keep = scenario.add_card_to_hand(P1, "Opponent's Spell B");
    let land_card = scenario.add_land_to_hand(P1, "Opponent's Island").id();

    let destroy_spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .id();

    let mut runner = scenario.build();

    // Sequester `destroy_spell` out of P0's hand during the exile step — the
    // filter scans every hand, and a nonland card in the caster's own hand
    // would otherwise join the candidate pool.
    {
        let state = runner.state_mut();
        state.objects.get_mut(&destroy_spell).unwrap().zone = Zone::Library;
        state.players[P0.0 as usize]
            .hand
            .retain(|&id| id != destroy_spell);
        state.players[P0.0 as usize]
            .library
            .push_back(destroy_spell);
    }

    // The bounded move: "exile a nonland card [from a hand] until <source>
    // leaves the battlefield" — one pick (no `multi_target` => choice count 1)
    // with the host-lifetime duration on the resolving ability.
    let mut ability = ResolvedAbility::new(
        Effect::ChangeZone {
            actor: engine::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: Some(Zone::Hand),
            destination: Zone::Exile,
            target: TargetFilter::Typed(TypedFilter {
                type_filters: vec![
                    TypeFilter::Card,
                    TypeFilter::Non(Box::new(TypeFilter::Land)),
                ],
                ..TypedFilter::default()
            }),
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: engine::types::zones::EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        },
        vec![],
        source,
        P0,
    );
    ability.duration = Some(Duration::UntilHostLeavesPlay);

    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("resolving the bounded exile must succeed");

    let WaitingFor::EffectZoneChoice {
        cards,
        count,
        duration,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "two eligible candidates must raise an interactive EffectZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(
        cards.contains(&pick) && cards.contains(&keep),
        "both nonland hand cards must be offered; got {cards:?}"
    );
    assert!(
        !cards.contains(&land_card),
        "the land must not be an eligible exile candidate"
    );
    assert_eq!(count, 1, "exactly one card is exiled");
    assert_eq!(
        duration,
        Some(Duration::UntilHostLeavesPlay),
        "review blocker 1: the bounded-move duration must be CARRIED on the \
         EffectZoneChoice round-trip, not dropped"
    );

    runner
        .act(GameAction::SelectCards { cards: vec![pick] })
        .expect("selecting one of the two candidates must succeed");

    assert_eq!(zone_of(&runner, pick), Zone::Exile, "chosen card exiled");
    assert_eq!(
        zone_of(&runner, keep),
        Zone::Hand,
        "unchosen card stays in hand"
    );
    assert!(
        runner.state().exile_links.iter().any(|link| {
            link.exiled_id == pick
                && link.source_id == source
                && link.kind
                    == ExileLinkKind::UntilSourceLeaves {
                        return_zone: Zone::Hand,
                    }
        }),
        "review blocker 1: the UntilSourceLeaves link must survive the \
         interactive EffectZoneChoice round-trip; got {:?}",
        runner.state().exile_links
    );

    // Restore the sequestered destroy spell and remove the source.
    {
        let state = runner.state_mut();
        state.objects.get_mut(&destroy_spell).unwrap().zone = Zone::Hand;
        state.players[P0.0 as usize]
            .library
            .retain(|&id| id != destroy_spell);
        state.players[P0.0 as usize].hand.push_back(destroy_spell);
    }
    runner.cast(destroy_spell).target_object(source).resolve();
    runner.advance_until_stack_empty();

    assert_eq!(
        zone_of(&runner, source),
        Zone::Graveyard,
        "the source should be destroyed"
    );
    assert_eq!(
        zone_of(&runner, pick),
        Zone::Hand,
        "the interactively chosen exile must RETURN when the source leaves — \
         not stay exiled forever"
    );
    assert!(
        runner.state().players[P1.0 as usize].hand.contains(&pick),
        "returned card must actually be back in P1's hand zone list"
    );
    assert!(
        !runner
            .state()
            .exile_links
            .iter()
            .any(|link| link.exiled_id == pick),
        "the exile link must be cleared once the card has returned"
    );
}

// Scryfall oracle id 5d4ea910-3b16-4f98-89be-c1b2cfff4bf0, exact-name response.
// Inline because Figure of Fable is not in the committed integration fixture.
const FIGURE_OF_FABLE: &str = "{G/W}: This creature becomes a Kithkin Scout with base power and toughness 2/3.\n\
{1}{G/W}{G/W}: If this creature is a Scout, it becomes a Kithkin Soldier with base power and toughness 4/5.\n\
{3}{G/W}{G/W}{G/W}: If this creature is a Soldier, it becomes a Kithkin Avatar with base power and toughness 7/8 and protection from each of your opponents.";

// Pinned MTGJSON FIN text, as in absolute_virtue_two_headed_giant.
const ABSOLUTE_VIRTUE: &str = "This spell can't be countered.\nFlying\nYou have protection from each of your opponents. (You can't be dealt damage, enchanted, or targeted by anything controlled by your opponents.)";

fn assert_definition_supported(definition: &AbilityDefinition) {
    assert!(
        !matches!(definition.effect.as_ref(), Effect::Unimplemented { .. }),
        "unsupported setup: {definition:?}"
    );
    if let Some(sub) = definition.sub_ability.as_deref() {
        assert_definition_supported(sub);
    }
    if let Some(other) = definition.else_ability.as_deref() {
        assert_definition_supported(other);
    }
}

fn fund_protection_board(scenario: &mut GameScenario, players: &[PlayerId]) {
    for &player in players {
        scenario.with_mana_pool(
            player,
            [
                ManaType::White,
                ManaType::Blue,
                ManaType::Black,
                ManaType::Red,
                ManaType::Green,
            ]
            .into_iter()
            .flat_map(|color| {
                (0..24).map(move |_| ManaUnit::new(color, ObjectId(0), false, vec![]))
            })
            .collect(),
        );
    }
}

fn add_player_protection(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Absolute Virtue", 8, 8)
        .as_legendary()
        .with_subtypes(vec!["Avatar", "Warrior"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White, ManaCostShard::Blue],
            generic: 6,
        })
        .from_oracle_text_with_keywords(&["Flying"], ABSOLUTE_VIRTUE)
        .id()
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().pending_trigger.is_none());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

// Stop at the first actual choice; never consume a trigger declaration or an optional effect.
fn pass_to_choice(runner: &mut GameRunner) {
    for _ in 0..32 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            || runner.state().stack.is_empty()
        {
            return;
        }
        runner
            .pass_holding_team()
            .expect("pass priority over the live stack");
    }
    panic!(
        "priority did not reach a choice: {:?}",
        runner.state().waiting_for
    );
}

fn give_priority(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..8 {
        let WaitingFor::Priority { player: current } = runner.state().waiting_for else {
            panic!("expected priority, got {:?}", runner.state().waiting_for);
        };
        if current == player {
            return;
        }
        runner
            .pass_holding_team()
            .expect("pass to the responding player");
    }
    panic!("priority never reached {player:?}");
}

fn announce_cloak(runner: &mut GameRunner, cloak: ObjectId, controller: PlayerId) {
    give_priority(runner, controller);
    runner
        .act(GameAction::CastSpell {
            object_id: cloak,
            card_id: runner.state().objects[&cloak].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("publicly cast Cloak and Dagger");
    pass_to_choice(runner);
    assert_eq!(zone_of(runner, cloak), Zone::Battlefield);
    let WaitingFor::TriggerTargetSelection { player, .. } = &runner.state().waiting_for else {
        panic!(
            "Cloak's ETB must ask for targets: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, controller);
    let pending = runner
        .state()
        .pending_trigger
        .as_ref()
        .expect("pending ETB");
    assert_eq!(pending.source_id, cloak);
    assert_eq!(pending.controller, controller);
    assert_eq!(pending.ability.controller, controller);
}

fn choose_player(runner: &mut GameRunner, player: PlayerId) {
    let WaitingFor::TriggerTargetSelection { selection, .. } = &runner.state().waiting_for else {
        panic!(
            "expected trigger player slot: {:?}",
            runner.state().waiting_for
        );
    };
    assert!(selection
        .current_legal_targets
        .contains(&TargetRef::Player(player)));
    assert!(selection
        .current_legal_targets
        .iter()
        .all(|target| matches!(target, TargetRef::Player(_))));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(player)),
        })
        .expect("choose the declared/companion player");
}

fn decline_cloak_exile(runner: &mut GameRunner, controller: PlayerId, revealed: ObjectId) {
    pass_to_choice(runner);
    assert!(runner.state().public_revealed_cards.contains(&revealed));
    let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for else {
        panic!(
            "expected optional exile after reveal: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(player, controller);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("explicitly decline exile");
    assert_eq!(zone_of(runner, revealed), Zone::Hand);
}

/// CR 608.2h: P0's resolved "protection from each of your opponents" names P1.
fn assert_opponent_protection(runner: &GameRunner, bearer: ObjectId) {
    assert!(runner.state().objects[&bearer]
        .keywords
        .contains(&Keyword::Protection(ProtectionTarget::FromPlayer(
            ControllerRef::SpecificPlayer { id: P1 }
        ))));
}

fn assert_protected_creature_offer(
    runner: &GameRunner,
    protected: ObjectId,
    ordinary: ObjectId,
    selected: bool,
) {
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Cloak target selection: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(
        target_slots.len(),
        3,
        "opponent, companion player, creature"
    );
    let targets = if selected {
        assert_eq!(selection.current_slot, 2);
        assert_eq!(
            selection.selected_slots,
            vec![Some(TargetRef::Player(P0)), Some(TargetRef::Player(P0))]
        );
        &selection.current_legal_targets
    } else {
        assert_eq!(selection.current_slot, 0);
        &target_slots[2].legal_targets
    };
    assert!(
        targets.contains(&TargetRef::Object(ordinary)),
        "ordinary Bear is a legal target"
    );
    // CR 603.3a + CR 702.16k: Bob controls the trigger; Alice only scopes "they control".
    assert!(
        !targets.contains(&TargetRef::Object(protected)),
        "protected bearer offered: {targets:?}"
    );
}

#[test]
fn cloak_excludes_activated_figure_of_fable_through_progressive_and_bulk_selection() {
    for bulk in [false, true] {
        let parsed = parse_oracle_text(FIGURE_OF_FABLE, "Figure of Fable", &[], &[], &[]);
        assert_eq!(parsed.abilities.len(), 3);
        for definition in &parsed.abilities {
            assert_definition_supported(definition);
        }
        let db = shared_card_db().expect("the committed integration card fixture is required");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        fund_protection_board(&mut scenario, &[P0, P1]);
        let figure = scenario
            .add_creature_from_oracle(P0, "Figure of Fable", 1, 1, FIGURE_OF_FABLE)
            .with_subtypes(vec!["Kithkin"])
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::GreenWhite],
                generic: 0,
            })
            .id();
        let ordinary = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let hand = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        let cloak = scenario.add_real_card(P1, "Cloak and Dagger, Entwined", Zone::Hand, db);
        let mut runner = scenario.build();
        // CR 205.1a: subtype replacement needs the runtime creature-type catalog.
        // GameScenario leaves it empty; include every type in the inline Figure forms.
        runner.state_mut().all_creature_types = ["Kithkin", "Scout", "Soldier", "Avatar"]
            .map(String::from)
            .into();
        for (index, power, toughness, subtype) in [
            (0, 2, 3, "Scout"),
            (1, 4, 5, "Soldier"),
            (2, 7, 8, "Avatar"),
        ] {
            runner.activate(figure, index).resolve();
            assert_settled(&runner);
            let object = &runner.state().objects[&figure];
            assert_eq!(
                (
                    object.power(Reader::Outside),
                    object.toughness(Reader::Outside)
                ),
                (Some(power), Some(toughness))
            );
            assert_eq!(
                object.card_types.subtypes,
                vec!["Kithkin".to_string(), subtype.to_string()]
            );
        }
        assert_opponent_protection(&runner, figure);
        // Fixture setup after the completed activations; no phase advance or fabricated trigger.
        runner.state_mut().active_player = P1;
        runner.state_mut().priority_player = P1;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
        announce_cloak(&mut runner, cloak, P1);
        assert_protected_creature_offer(&runner, figure, ordinary, false);
        if bulk {
            let before = runner.state().waiting_for.clone();
            let pending = runner.state().pending_trigger.clone();
            assert!(runner
                .act(GameAction::SelectTargets {
                    targets: vec![
                        TargetRef::Player(P0),
                        TargetRef::Player(P0),
                        TargetRef::Object(figure)
                    ],
                })
                .is_err());
            assert_eq!(runner.state().waiting_for, before);
            assert_eq!(runner.state().pending_trigger, pending);
            runner
                .act(GameAction::SelectTargets {
                    targets: vec![
                        TargetRef::Player(P0),
                        TargetRef::Player(P0),
                        TargetRef::Object(ordinary),
                    ],
                })
                .expect("bulk declaration chooses only the ordinary Bear");
        } else {
            choose_player(&mut runner, P0);
            choose_player(&mut runner, P0);
            assert_protected_creature_offer(&runner, figure, ordinary, true);
            let before = runner.state().waiting_for.clone();
            let pending = runner.state().pending_trigger.clone();
            assert!(runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(figure)),
                })
                .is_err());
            assert_eq!(runner.state().waiting_for, before);
            assert_eq!(runner.state().pending_trigger, pending);
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(ordinary)),
                })
                .expect("ordinary Bear remains selectable");
        }
        decline_cloak_exile(&mut runner, P1, hand);
        assert_settled(&runner);
        for object in [cloak, figure, ordinary] {
            assert_eq!(zone_of(&runner, object), Zone::Battlefield);
        }
    }
}

#[test]
fn cloak_excludes_courageous_resolve_bear_and_can_omit_its_only_creature() {
    for with_ordinary in [true, false] {
        let db = shared_card_db().expect("the committed integration card fixture is required");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_life(P0, 20);
        fund_protection_board(&mut scenario, &[P0, P1]);
        let protected = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let ordinary = with_ordinary
            .then(|| scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db));
        let drawn = scenario.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
        let resolve = scenario.add_real_card(P0, "Courageous Resolve", Zone::Hand, db);
        let cloak = scenario.add_real_card(P1, "Cloak and Dagger, Entwined", Zone::Hand, db);
        let mut runner = scenario.build();
        // Alice responds during Bob's main phase, so protection cannot expire before his Cloak.
        runner.state_mut().active_player = P1;
        runner
            .cast(resolve)
            .target_object(protected)
            .resolve()
            .assert_hand_drawn(P0, 1);
        assert_settled(&runner);
        assert_eq!(zone_of(&runner, drawn), Zone::Hand);
        assert_opponent_protection(&runner, protected);
        announce_cloak(&mut runner, cloak, P1);
        if let Some(ordinary) = ordinary {
            assert_protected_creature_offer(&runner, protected, ordinary, false);
        }
        choose_player(&mut runner, P0);
        choose_player(&mut runner, P0);
        if let Some(ordinary) = ordinary {
            assert_protected_creature_offer(&runner, protected, ordinary, true);
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(ordinary)),
                })
                .expect("choose ordinary Bear");
        } else {
            // An empty optional creature slot may be skipped by the target walker.
            match &runner.state().waiting_for {
                WaitingFor::TriggerTargetSelection {
                    selection,
                    target_slots,
                    ..
                } => {
                    assert_eq!(selection.current_slot, 2);
                    assert!(target_slots[2].optional);
                    assert!(selection.current_legal_targets.is_empty());
                    runner
                        .act(GameAction::ChooseTarget { target: None })
                        .expect("omit creature");
                }
                WaitingFor::Priority { .. } => {}
                other => panic!("unexpected empty-creature completion: {other:?}"),
            }
        }
        decline_cloak_exile(&mut runner, P1, drawn);
        assert_settled(&runner);
        assert_eq!(zone_of(&runner, protected), Zone::Battlefield);
        assert_eq!(zone_of(&runner, cloak), Zone::Battlefield);
    }
}

fn omit_cloak_creature(runner: &mut GameRunner, opponent: PlayerId) {
    choose_player(runner, opponent);
    choose_player(runner, opponent);
    if let WaitingFor::TriggerTargetSelection {
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    {
        assert!(target_slots[selection.current_slot].optional);
        runner
            .act(GameAction::ChooseTarget { target: None })
            .expect("omit optional creature");
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn cast_copy_mode(runner: &mut GameRunner, spell: ObjectId, target: ObjectId, player: PlayerId) {
    give_priority(runner, player);
    runner
        .cast(spell)
        .modes(&[0])
        .target_object(target)
        .commit();
    pass_to_choice(runner);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::CopyRetarget { player: actor, .. } if actor == player)
    );
}

fn assert_copy_player_pool(
    runner: &GameRunner,
    actor: PlayerId,
    allowed: PlayerId,
    protected: PlayerId,
) -> ObjectId {
    let WaitingFor::CopyRetarget {
        player,
        copy_id,
        target_slots,
        current_slot,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected copy retarget prompt: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, actor);
    assert_eq!(
        target_slots.len(),
        1,
        "only the head opponent position is addressable"
    );
    assert_eq!(*current_slot, 0);
    let pool = &target_slots[0].legal_alternatives;
    assert!(pool.contains(&TargetRef::Player(allowed)));
    // CR 707.10 + CR 702.16k: protection reads the copy controller, not its source snapshot.
    assert!(!pool.contains(&TargetRef::Player(protected)));
    *copy_id
}

#[test]
fn copied_cloak_trigger_uses_copy_controller_and_may_keep_original_target() {
    let bob = PlayerId(2);
    let dana = PlayerId(3);
    for keep_original in [false, true] {
        let db = shared_card_db().expect("the committed integration card fixture is required");
        let mut scenario =
            GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 11479);
        scenario.at_phase(Phase::PreCombatMain);
        fund_protection_board(&mut scenario, &[P0, P1, bob, dana]);
        add_player_protection(&mut scenario, P1);
        let cloak = scenario.add_real_card(P0, "Cloak and Dagger, Entwined", Zone::Hand, db);
        let favor = scenario.add_real_card(bob, "Return the Favor", Zone::Hand, db);
        let alice_hand = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        let dana_hand = scenario.add_real_card(dana, "Lightning Bolt", Zone::Hand, db);
        let mut runner = scenario.build();
        engine::game::layers::evaluate_layers(runner.state_mut());
        // CR 102.3 + CR 702.16k: Charlie is protected from Bob, not teammate Alice.
        assert!(engine::game::static_abilities::player_protection_from(
            runner.state(),
            P1,
            Some(favor),
        ));
        assert!(!engine::game::static_abilities::player_protection_from(
            runner.state(),
            P1,
            Some(cloak),
        ));
        announce_cloak(&mut runner, cloak, P0);
        omit_cloak_creature(&mut runner, dana);
        let original = runner.state().stack.last().expect("original ETB").id;
        cast_copy_mode(&mut runner, favor, original, bob);
        let copy = assert_copy_player_pool(&runner, bob, P0, P1);
        let before = runner.state().waiting_for.clone();
        assert!(runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Player(P1)),
            })
            .is_err());
        assert_eq!(runner.state().waiting_for, before);
        runner
            .act(GameAction::ChooseTarget {
                target: (!keep_original).then_some(TargetRef::Player(P0)),
            })
            .expect("retarget to Alice or keep Dana");
        // CR 707.10c: Keep preserves Dana even when she is illegal for Bob.
        // Inspect stored declarations before either trigger can resolve.
        let copied_entry = runner
            .state()
            .stack
            .iter()
            .find(|entry| entry.id == copy)
            .unwrap();
        let StackEntryKind::TriggeredAbility { ability, .. } = &copied_entry.kind else {
            panic!("copy must remain a triggered ability");
        };
        assert_eq!(
            engine::game::ability_utils::declared_targets_in_chain(ability).first(),
            Some(&TargetRef::Player(if keep_original { dana } else { P0 })),
        );
        let original_entry = runner
            .state()
            .stack
            .iter()
            .find(|entry| entry.id == original)
            .unwrap();
        let StackEntryKind::TriggeredAbility { ability, .. } = &original_entry.kind else {
            panic!("original must remain a triggered ability");
        };
        assert_eq!(
            engine::game::ability_utils::declared_targets_in_chain(ability).first(),
            Some(&TargetRef::Player(dana)),
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        let copied = runner
            .state()
            .stack
            .iter()
            .find(|entry| entry.id == copy)
            .expect("copied ETB");
        assert_eq!(copied.source_id, cloak);
        assert_eq!(copied.controller, bob);
        let StackEntryKind::TriggeredAbility { ability, .. } = &copied.kind else {
            panic!("copy must remain a triggered ability");
        };
        assert_eq!(ability.controller, bob);
        assert_eq!(
            ability
                .trigger_source
                .as_ref()
                .expect("copied source observation")
                .lki
                .controller,
            P0
        );
        assert_eq!(
            runner
                .state()
                .stack
                .iter()
                .find(|entry| entry.id == original)
                .unwrap()
                .controller,
            P0
        );
        if !keep_original {
            decline_cloak_exile(&mut runner, bob, alice_hand);
            assert!(!runner.state().public_revealed_cards.contains(&dana_hand));
        }
        // CR 707.10c + CR 608.2b: keeping Dana is permitted even though resolution may reject her.
        decline_cloak_exile(&mut runner, P0, dana_hand);
        assert_settled(&runner);
        assert_eq!(zone_of(&runner, cloak), Zone::Battlefield);
    }
}

#[test]
fn copied_cloak_trigger_retargets_reveal_and_hand_exile_in_free_for_all() {
    let dana = PlayerId(2);
    // Fresh games: interactive accept, automatic accept, decline, empty hand,
    // and Keep. Dana remains a legal opponent of Bob in every game.
    for (alice_cards, accept, keep_original) in [
        (2, true, false),
        (1, true, false),
        (2, false, false),
        (0, true, false),
        (2, false, true),
    ] {
        let db = shared_card_db().expect("the committed integration card fixture is required");
        let mut scenario = GameScenario::new_with_format(FormatConfig::free_for_all(), 3, 11479);
        scenario.at_phase(Phase::PreCombatMain);
        fund_protection_board(&mut scenario, &[P0, P1, dana]);
        let cloak = scenario.add_real_card(P0, "Cloak and Dagger, Entwined", Zone::Hand, db);
        let favor = scenario.add_real_card(P1, "Return the Favor", Zone::Hand, db);
        let alice_hand: Vec<_> = (0..alice_cards)
            .map(|_| scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db))
            .collect();
        // In the empty case the hand is genuinely empty, not merely land-only.
        let land = (alice_cards != 0).then(|| scenario.add_real_card(P0, "Plains", Zone::Hand, db));
        let dana_hand = scenario.add_real_card(dana, "Lightning Bolt", Zone::Hand, db);
        let bob_hand = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
        let mut runner = scenario.build();
        let execute = runner.state().objects[&cloak]
            .trigger_definitions
            .iter_all()
            .next()
            .expect("loaded Cloak ETB")
            .definition
            .execute
            .as_deref()
            .expect("loaded Cloak ETB execute");
        assert_definition_supported(execute);
        announce_cloak(&mut runner, cloak, P0);
        omit_cloak_creature(&mut runner, dana);
        let original = runner.state().stack.last().expect("original ETB").id;
        let original_ability = runner.state().stack.last().unwrap().ability().unwrap();
        assert_eq!(original_ability.targets, vec![TargetRef::Player(dana)]);
        assert_eq!(
            original_ability.sub_ability.as_deref().unwrap().targets,
            vec![TargetRef::Player(dana)],
        );
        cast_copy_mode(&mut runner, favor, original, P1);
        let WaitingFor::CopyRetarget {
            player,
            copy_id,
            target_slots,
            current_slot,
            can_keep_rest,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("expected copy retarget");
        };
        assert_eq!(*player, P1);
        assert_eq!(*current_slot, 0);
        assert_eq!(target_slots.len(), 1);
        assert_eq!(target_slots[0].current, Some(TargetRef::Player(dana)));
        assert!(target_slots[0].address.is_some());
        assert!(target_slots[0].can_keep && *can_keep_rest);
        assert!(target_slots[0]
            .legal_alternatives
            .contains(&TargetRef::Player(P0)));
        assert!(engine::game::players::is_opponent(runner.state(), P1, dana));
        assert!(engine::game::players::is_opponent(runner.state(), P1, P0));
        let copy = *copy_id;
        runner
            .act(GameAction::ChooseTarget {
                target: (!keep_original).then_some(TargetRef::Player(P0)),
            })
            .expect("retarget to Alice or keep Dana");
        let expected_player = if keep_original { dana } else { P0 };
        for (id, controller, head) in [(copy, P1, expected_player), (original, P0, dana)] {
            let entry = runner
                .state()
                .stack
                .iter()
                .find(|entry| entry.id == id)
                .unwrap();
            assert_eq!(entry.source_id, cloak);
            assert_eq!(entry.controller, controller);
            let StackEntryKind::TriggeredAbility { ability, .. } = &entry.kind else {
                panic!("Cloak carrier must be a trigger");
            };
            assert_eq!(ability.controller, controller);
            assert_eq!(
                engine::game::ability_utils::declared_targets_in_chain(ability).first(),
                Some(&TargetRef::Player(head)),
            );
            // Deliberately preserve the hostile stale companion, not a repaired vector.
            assert_eq!(
                ability.sub_ability.as_deref().unwrap().targets,
                vec![TargetRef::Player(dana)],
            );
        }
        let expected_hand: Vec<_> = runner
            .state()
            .players
            .iter()
            .find(|player| player.id == expected_player)
            .unwrap()
            .hand
            .iter()
            .copied()
            .collect();
        let mut copy_events = Vec::new();
        for _ in 0..32 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
                || !runner.state().stack.iter().any(|entry| entry.id == copy)
            {
                break;
            }
            copy_events.extend(runner.pass_holding_team().expect("resolve copied trigger"));
        }
        let reveals: Vec<_> = copy_events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CardsRevealed {
                    player, card_ids, ..
                } => Some((*player, card_ids.clone())),
                _ => None,
            })
            .collect();
        // CR 707.10c + CR 608.2c: the copy reads its decided opponent,
        // never the still-legal copied companion or another same-source entry.
        if expected_hand.is_empty() {
            assert!(reveals.is_empty());
        } else {
            assert_eq!(reveals, vec![(expected_player, expected_hand.clone())]);
            for viewer in [P0, P1, dana] {
                let view =
                    engine::game::visibility::filter_state_for_viewer(runner.state(), viewer);
                for id in &expected_hand {
                    assert_eq!(view.objects[id].name, runner.state().objects[id].name);
                }
            }
        }
        assert!(runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.id == original));
        if !keep_original {
            assert!(!runner.state().public_revealed_cards.contains(&dana_hand));
        }
        assert!(!runner.state().public_revealed_cards.contains(&bob_hand));

        if expected_hand.is_empty() {
            // Empty feasibility may skip the optional prompt. If offered, it
            // must still complete without finding Dana's nonempty hand.
            match runner.state().waiting_for {
                WaitingFor::OptionalEffectChoice { player, .. } => {
                    assert_eq!(player, P1);
                    runner
                        .act(GameAction::DecideOptionalEffect { accept: true })
                        .unwrap();
                }
                WaitingFor::Priority { .. } => {}
                ref other => panic!("unexpected empty-hand state: {other:?}"),
            }
        } else {
            let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for else {
                panic!(
                    "copy must offer its optional exile: {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!(player, P1);
            runner
                .act(GameAction::DecideOptionalEffect { accept })
                .unwrap();
            if accept {
                if alice_cards == 2 {
                    let WaitingFor::EffectZoneChoice {
                        player,
                        cards,
                        destination,
                        duration,
                        ..
                    } = &runner.state().waiting_for
                    else {
                        panic!("two Alice Bolts must require a card choice");
                    };
                    assert_eq!(*player, P1);
                    assert_eq!(*destination, Some(Zone::Exile));
                    assert_eq!(*duration, Some(Duration::UntilHostLeavesPlay));
                    let mut actual = cards.clone();
                    let mut expected = alice_hand.clone();
                    actual.sort();
                    expected.sort();
                    assert_eq!(actual, expected, "only Alice's two nonland occurrences");
                    let before = runner.state().waiting_for.clone();
                    assert!(runner
                        .act(GameAction::SelectCards {
                            cards: vec![dana_hand]
                        })
                        .is_err());
                    assert_eq!(runner.state().waiting_for, before);
                    runner
                        .act(GameAction::SelectCards {
                            cards: vec![alice_hand[0]],
                        })
                        .unwrap();
                }
                assert_eq!(zone_of(&runner, alice_hand[0]), Zone::Exile);
                assert!(runner.state().exile_links.iter().any(|link| {
                    link.exiled_id == alice_hand[0]
                        && link.source_id == cloak
                        && link.kind
                            == ExileLinkKind::UntilSourceLeaves {
                                return_zone: Zone::Hand,
                            }
                }));
            }
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(!runner.state().stack.iter().any(|entry| entry.id == copy));
        assert!(runner.state().active_ability_continuation().is_none());
        for (index, id) in alice_hand.iter().enumerate() {
            let exiled = accept && !keep_original && index == 0;
            assert_eq!(
                zone_of(&runner, *id),
                if exiled { Zone::Exile } else { Zone::Hand }
            );
        }
        if let Some(land) = land {
            assert_eq!(zone_of(&runner, land), Zone::Hand);
        }
        assert_eq!(zone_of(&runner, dana_hand), Zone::Hand);
        assert_eq!(zone_of(&runner, bob_hand), Zone::Hand);

        // Positive later Dana reveal proves the earlier negative's boundary.
        let mut original_events = Vec::new();
        for _ in 0..32 {
            if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
                break;
            }
            original_events.extend(
                runner
                    .pass_holding_team()
                    .expect("resolve original trigger"),
            );
        }
        let original_reveals: Vec<_> = original_events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CardsRevealed {
                    player, card_ids, ..
                } => Some((*player, card_ids.clone())),
                _ => None,
            })
            .collect();
        assert_eq!(original_reveals, vec![(dana, vec![dana_hand])]);
        let WaitingFor::OptionalEffectChoice { player, .. } = runner.state().waiting_for else {
            panic!("original must offer Dana's exile");
        };
        assert_eq!(player, P0);
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .unwrap();
        assert_settled(&runner);
        assert!(runner.state().active_ability_continuation().is_none());
        assert_eq!(zone_of(&runner, dana_hand), Zone::Hand);
    }
}

#[test]
fn full_card_empty_hand_still_exiles_and_returns_the_chosen_creature() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    fund_protection_board(&mut scenario, &[P0, P1]);
    let cloak = scenario.add_real_card(P0, "Cloak and Dagger, Entwined", Zone::Hand, db);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let mut runner = scenario.build();
    assert!(runner.state().players[1].hand.is_empty());
    runner
        .cast(cloak)
        .target_player(P1)
        .target_object(bear)
        .accept_optional()
        .resolve();
    // CR 608.2c: the chosen-creature alternative does not depend on a nonempty hand.
    assert_eq!(zone_of(&runner, bear), Zone::Exile);
    assert!(runner.state().exile_links.iter().any(|link| {
        link.source_id == cloak
            && link.exiled_id == bear
            && link.kind
                == ExileLinkKind::UntilSourceLeaves {
                    return_zone: Zone::Battlefield,
                }
    }));
    assert_settled(&runner);
    runner.cast(murder).target_object(cloak).resolve();
    assert_eq!(zone_of(&runner, cloak), Zone::Graveyard);
    assert_eq!(zone_of(&runner, bear), Zone::Battlefield);
    assert!(!runner
        .state()
        .exile_links
        .iter()
        .any(|link| link.exiled_id == bear));
    assert_settled(&runner);
    assert!(runner.state().active_ability_continuation().is_none());
}

#[test]
fn deflecting_swat_chooser_does_not_control_the_cloak_trigger() {
    let bob = PlayerId(2);
    let dana = PlayerId(3);
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 11480);
    scenario.at_phase(Phase::PreCombatMain);
    fund_protection_board(&mut scenario, &[P0, P1, bob, dana]);
    add_player_protection(&mut scenario, P1);
    let cloak = scenario.add_real_card(bob, "Cloak and Dagger, Entwined", Zone::Hand, db);
    let swat = scenario.add_real_card(P0, "Deflecting Swat", Zone::Hand, db);
    let hand = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().active_player = bob;
    runner.state_mut().priority_player = bob;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: bob };
    engine::game::layers::evaluate_layers(runner.state_mut());
    // CR 102.3 + CR 702.16k: Bob's source is opposed; chooser Alice's is not.
    assert!(engine::game::static_abilities::player_protection_from(
        runner.state(),
        P1,
        Some(cloak),
    ));
    assert!(!engine::game::static_abilities::player_protection_from(
        runner.state(),
        P1,
        Some(swat),
    ));
    announce_cloak(&mut runner, cloak, bob);
    omit_cloak_creature(&mut runner, P0);
    let trigger = runner.state().stack.last().expect("Cloak trigger").id;
    give_priority(&mut runner, P0);
    runner.cast(swat).target_object(trigger).commit();
    pass_to_choice(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Swat");
    let WaitingFor::RetargetChoice {
        player,
        stack_entry_index,
        slot_pools,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Swat retarget choice: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(runner.state().stack[*stack_entry_index].id, trigger);
    assert_eq!(runner.state().stack[*stack_entry_index].controller, bob);
    assert_eq!(slot_pools.len(), 1);
    assert!(slot_pools[0].contains(&TargetRef::Player(P0)));
    // CR 115.7d + CR 702.16k: Alice chooses; Bob still controls the affected trigger.
    assert!(!slot_pools[0].contains(&TargetRef::Player(P1)));
    let before = runner.state().waiting_for.clone();
    let stack = runner.state().stack.clone();
    assert!(runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![Some(TargetRef::Player(P1))],
        })
        .is_err());
    assert_eq!(runner.state().waiting_for, before);
    assert_eq!(runner.state().stack, stack);
    runner
        .act(GameAction::RetargetSpell {
            new_targets: vec![None],
        })
        .expect("keep Alice");
    decline_cloak_exile(&mut runner, bob, hand);
    assert_settled(&runner);
}

#[test]
fn chimera_exchanged_twincast_copies_bolt_under_current_spell_control() {
    for exchange in [true, false] {
        let db = shared_card_db().expect("the committed integration card fixture is required");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        fund_protection_board(&mut scenario, &[P0, P1]);
        let chimera = scenario.add_real_card(P0, "Perplexing Chimera", Zone::Battlefield, db);
        let protected = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let original_target = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        let ordinary = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Forest", Zone::Library, db);
        let resolve = scenario.add_real_card(P0, "Courageous Resolve", Zone::Hand, db);
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        let twincast = scenario.add_real_card(P1, "Twincast", Zone::Hand, db);
        let mut runner = scenario.build();
        runner.cast(resolve).target_object(protected).resolve();
        assert_settled(&runner);
        assert_opponent_protection(&runner, protected);
        runner.cast(bolt).target_object(original_target).commit();
        give_priority(&mut runner, P1);
        runner.cast(twincast).target_object(bolt).commit();
        pass_to_choice(&mut runner);
        let WaitingFor::OptionalEffectChoice {
            player, source_id, ..
        } = runner.state().waiting_for
        else {
            panic!(
                "expected Chimera exchange: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, P0);
        assert_eq!(source_id, chimera);
        runner
            .act(GameAction::DecideOptionalEffect { accept: exchange })
            .expect("decide exchange");
        if exchange {
            // CR 112.2: the live stack spell changes controller without changing zones.
            assert_eq!(runner.state().objects[&twincast].controller, P0);
            assert_eq!(runner.state().objects[&twincast].zone, Zone::Stack);
            assert_eq!(runner.state().objects[&chimera].controller, P1);
            let entry = runner
                .state()
                .stack
                .iter()
                .find(|entry| entry.id == twincast)
                .unwrap();
            let StackEntryKind::Spell {
                ability: Some(ability),
                ..
            } = &entry.kind
            else {
                panic!("Twincast must remain a spell");
            };
            assert_eq!(
                ability.controller, P1,
                "baked caster differs from live controller"
            );
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player: P0, .. }
            ));
            runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .expect("choose new Twincast targets");
            let WaitingFor::RetargetChoice { slot_pools, .. } = &runner.state().waiting_for else {
                panic!("expected Twincast retarget choice");
            };
            assert!(slot_pools[0].contains(&TargetRef::Object(bolt)));
            runner
                .act(GameAction::RetargetSpell {
                    new_targets: vec![None],
                })
                .expect("keep original Bolt");
        } else {
            assert_eq!(runner.state().objects[&twincast].controller, P1);
            assert_eq!(runner.state().objects[&chimera].controller, P0);
        }
        pass_to_choice(&mut runner);
        let WaitingFor::CopyRetarget {
            player,
            copy_id,
            target_slots,
            current_slot,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Bolt-copy targets: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, if exchange { P0 } else { P1 });
        let copy = *copy_id;
        assert_eq!(target_slots.len(), 1);
        let pool = &target_slots[*current_slot].legal_alternatives;
        // CR 707.10c: the retained target is represented by keep, not a new alternative.
        assert_eq!(
            target_slots[*current_slot].current,
            Some(TargetRef::Object(original_target))
        );
        assert!(target_slots[*current_slot].can_keep);
        assert!(pool.contains(&TargetRef::Object(ordinary)));
        // CR 112.2 + CR 707.10 + CR 702.16k: the exchanged spell makes Alice's copy.
        assert_eq!(pool.contains(&TargetRef::Object(protected)), exchange);
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(if exchange {
                    protected
                } else {
                    ordinary
                })),
            })
            .expect("choose legal copy target");
        let entry = runner
            .state()
            .stack
            .iter()
            .find(|entry| entry.id == copy)
            .expect("Bolt copy");
        assert_eq!(entry.controller, if exchange { P0 } else { P1 });
        assert_eq!(
            entry.source_id, copy,
            "spell copies have their own source object"
        );
        runner.advance_until_stack_empty();
        assert_settled(&runner);
        assert_eq!(zone_of(&runner, original_target), Zone::Graveyard);
        assert_eq!(
            zone_of(&runner, ordinary),
            if exchange {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        assert_eq!(
            zone_of(&runner, protected),
            if exchange {
                Zone::Graveyard
            } else {
                Zone::Battlefield
            }
        );
    }
}

#[test]
fn cabal_therapist_reflexive_copy_keeps_creator_and_copy_controllers_separate() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Upkeep);
    // Mana pools empty during phase advancement; printed Mountains fund Bob's response.
    for _ in 0..3 {
        scenario.add_real_card(P1, "Mountain", Zone::Battlefield, db);
    }
    add_player_protection(&mut scenario, P0);
    let therapist = scenario.add_real_card(P0, "Cabal Therapist", Zone::Battlefield, db);
    let fodder = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let alice_hand = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
    let bob_hand = scenario.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    scenario.add_real_card(P0, "Forest", Zone::Library, db);
    scenario.add_real_card(P1, "Forest", Zone::Library, db);
    let favor = scenario.add_real_card(P1, "Return the Favor", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.state_mut().all_card_names = ["Lightning Bolt", "Forest"].map(String::from).into();
    engine::game::layers::evaluate_layers(runner.state_mut());
    assert!(engine::game::static_abilities::player_protection_from(
        runner.state(),
        P0,
        Some(favor),
    ));
    assert!(!engine::game::static_abilities::player_protection_from(
        runner.state(),
        P0,
        Some(therapist),
    ));
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, therapist);
    pass_to_choice(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept sacrifice");
    let WaitingFor::EffectZoneChoice { cards, .. } = &runner.state().waiting_for else {
        panic!("expected creature sacrifice");
    };
    assert!(cards.contains(&fodder));
    let sacrifice = runner
        .act(GameAction::SelectCards {
            cards: vec![fodder],
        })
        .expect("sacrifice Bear");
    assert!(!sacrifice
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::CardNamed { .. })));
    assert_eq!(zone_of(&runner, fodder), Zone::Graveyard);
    choose_player(&mut runner, P0);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "reflexive is independent of its resolved parent"
    );
    let original = runner.state().stack[0].id;
    assert_eq!(runner.state().stack[0].controller, P0);
    cast_copy_mode(&mut runner, favor, original, P1);
    let copy = assert_copy_player_pool(&runner, P1, P1, P0);
    let retarget = runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("copy targets Bob");
    assert!(!retarget
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::CardNamed { .. })));
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == copy)
        .expect("reflexive copy");
    // CR 603.12 + CR 603.7e + CR 707.10b: same source, independent copy controller.
    assert_eq!(entry.source_id, therapist);
    assert_eq!(entry.controller, P1);
    for (controller, revealed) in [(P1, bob_hand), (P0, alice_hand)] {
        pass_to_choice(&mut runner);
        let WaitingFor::NamedChoice { player, .. } = runner.state().waiting_for else {
            panic!(
                "name only as reflexive resolves: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(player, controller);
        let named = runner
            .act(GameAction::ChooseOption {
                choice: "Lightning Bolt".into(),
            })
            .expect("name at resolution");
        assert!(named.events.iter().any(|event| matches!(
            event,
            GameEvent::CardNamed { player_id, name, .. }
                if *player_id == controller && name == "Lightning Bolt"
        )));
        assert!(runner.state().public_revealed_cards.contains(&revealed));
    }
    assert_settled(&runner);
    assert_eq!(zone_of(&runner, therapist), Zone::Battlefield);
}
