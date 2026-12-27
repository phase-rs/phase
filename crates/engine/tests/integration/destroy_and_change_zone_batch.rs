//! R4c: staged destruction and ChangeZone populations.
//!
//! These rows drive the real card paths (CR 701.8a destruction, CR 608.2c
//! zone changes) through the common staged owner. The discriminating property
//! is that one announced simultaneous operation settles every member even when
//! a replacement choice pauses the first one; the base loop dropped the
//! unprocessed suffix.
//!
//! Carried matrix rows (existing coverage, no new row added here):
//! - C7 (Duplicity + Donate): `opponent_gains_control_from_you_trigger::`
//!   (`duplicity_*`) drives the five-card mass staging and the lose-control
//!   trigger; `control_change_evidence_never_reaches_a_viewer` stays green.
//! - C8 (ChangeZone saves): the migrated trigger rows serialize/deserialize a
//!   parked staged ChangeZone at consultation and delivery; the extended C6b
//!   fixture pins the pre-pause negative and completion counts, not the
//!   post-completion moved ledger (the chained consumer's per-effect publish
//!   overwrites it). D8 here covers a raw staged Destroy save. A direct
//!   marker+batch wire round-trip row remains a carried gap.
//! - V1 (privacy): `zone_pipeline::staged_arrangement_prompt_and_payload_are_redacted_for_every_viewer`
//!   (R4b batch-owned Library Top/Bottom arrangement) plus
//!   `a_public_concession_settles_a_staged_arrangement_prompt`.
//! - E1 (elimination): `leaving_owner_cancels_paused_change_zone_member_and_drains_surviving_tail`
//!   and `a_public_concession_settles_a_staged_arrangement_prompt`.

use engine::game::ability_utils::build_resolved_from_def;
use engine::game::effects::change_zone::resolve_all;
use engine::game::effects::resolve_ability_chain;
use engine::game::engine::apply_as_current;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::object_reads::Reader;
use engine::game::sba::check_state_based_actions;
use engine::game::scenario::{GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::create_object;
use engine::parser::oracle_effect::parse_effect_chain;
use engine::types::ability::{
    AbilityDefinition, AbilityKind, DelayedTriggerCondition, DelayedTriggerLifetime, Effect,
    ReplacementDefinition, ReplacementMode, ResolvedAbility, TargetFilter, TargetRef,
    TriggerDefinition, TypedFilter,
};
use engine::types::ability::{
    ControllerRef, EffectKind, FaceDownProfile, LibraryShuffleMode, QuantityExpr,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    DelayedTrigger, GameState, PersistedGameState, PersistedRestoreFinalization,
    ReplacementChoiceKind, WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef};
use engine::types::keywords::Keyword;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::proposed_event::{AppliedReplacementKey, ProposedEvent};
use engine::types::replacements::ReplacementEvent;
use engine::types::triggers::TriggerMode;
use engine::types::zones::EtbTapState;
use engine::types::zones::Zone;

const DAY_OF_JUDGMENT: &str = "Destroy all creatures.";
const HEX: &str = "Destroy six target creatures.";
const FINAL_JUDGMENT: &str = "Exile all creatures.";
// Full printed Oracle, including the alternate casting mode.
const VENGEFUL_REGROWTH: &str = "Return up to three target land cards from your graveyard to the battlefield tapped. Create that many 4/2 green Plant Warrior creature tokens with reach.\nFlashback {6}{G}{G} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
// Infrastructure exception: Vengeful Regrowth is the printed analogue. C10
// isolates its return instruction to observe the LAST instruction's zone-change
// ledger; the full printed token consumer is exercised by C5 below.
const VENGEFUL_REGROWTH_RETURN_ONLY: &str =
    "Return up to three target land cards from your graveyard to the battlefield tapped.";

// Infrastructure exception: Drudge Skeletons is the printed analogue. Install
// the shield its regeneration ability would create, without activating it.
fn regeneration_shield() -> ReplacementDefinition {
    ReplacementDefinition::new(ReplacementEvent::Destroy)
        .valid_card(TargetFilter::SelfRef)
        .description("Regenerate".to_string())
        .regeneration_shield()
}

fn zone_of(outcome: &Outcome, id: ObjectId) -> Zone {
    outcome.zone_of(id)
}

fn effect_resolved_events(outcome: &Outcome) -> usize {
    outcome
        .events()
        .iter()
        .filter(|event| matches!(event, GameEvent::EffectResolved { .. }))
        .count()
}

fn zone_changed_for(outcome: &Outcome, ids: &[ObjectId]) -> Vec<ObjectId> {
    outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged { object_id, .. } if ids.contains(object_id) => Some(*object_id),
            _ => None,
        })
        .collect()
}

fn destroyed_events(outcome: &Outcome) -> usize {
    outcome
        .events()
        .iter()
        .filter(|event| matches!(event, GameEvent::CreatureDestroyed { .. }))
        .count()
}

/// D1: a mass destruction settles every non-indestructible member and emits
/// exactly one `CreatureDestroyed` per destroyed creature.
#[test]
fn d1_mass_destroy_settles_the_whole_population() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    let c = scenario.add_creature(P0, "Bear C", 2, 2).id();
    let indestructible = scenario
        .add_creature(P0, "Adamant Titan", 3, 3)
        .indestructible()
        .id();
    let wrath = scenario
        .add_spell_to_hand_from_oracle(P0, "Day of Judgment", false, DAY_OF_JUDGMENT)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();
    let outcome = runner.cast(wrath).resolve();

    for id in [a, b, c] {
        assert_eq!(
            zone_of(&outcome, id),
            Zone::Graveyard,
            "every normal creature is destroyed by the staged mass population"
        );
    }
    assert_eq!(
        zone_of(&outcome, indestructible),
        Zone::Battlefield,
        "the indestructible member is a `Remained` terminal"
    );
    assert_eq!(
        destroyed_events(&outcome),
        3,
        "exactly one CreatureDestroyed per destroyed member"
    );
    let mut mass_changes = zone_changed_for(&outcome, &[a, b, c]);
    mass_changes.sort_unstable();
    let mut expected_members = vec![a, b, c];
    expected_members.sort_unstable();
    assert_eq!(
        mass_changes, expected_members,
        "each member's occurrence is emitted exactly once"
    );
    assert_eq!(
        effect_resolved_events(&outcome),
        1,
        "one completion event for the whole population"
    );
    assert!(
        outcome
            .state()
            .resolution_stack
            .iter()
            .all(|frame| !matches!(
                frame,
                engine::types::resolution::ResolutionFrame::BatchDelivery(_)
            )),
        "the staged owner retires once the group is completed and latched"
    );
}

/// D3: a competing-replacement pause on the FIRST member must not drop the
/// second creature. The base per-member loop returned on the pause and lost the
/// unprocessed suffix.
#[test]
fn d3_first_member_pause_keeps_the_remaining_population() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shielded = {
        let mut builder = scenario.add_creature(P0, "Shielded Bear", 2, 2);
        let id = builder.id();
        builder.with_replacement_definition(regeneration_shield());
        id
    };
    scenario.with_counter(shielded, CounterType::Shield, 1);
    let second = scenario.add_creature(P0, "Other Bear", 2, 2).id();
    let day = scenario
        .add_spell_to_hand_from_oracle(P0, "Day of Judgment", false, DAY_OF_JUDGMENT)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();
    let outcome = runner.cast(day).replacement_choice(0).resolve();

    assert_eq!(
        zone_of(&outcome, shielded),
        Zone::Battlefield,
        "the first member's chosen replacement prevented its destruction"
    );
    assert_eq!(
        zone_of(&outcome, second),
        Zone::Graveyard,
        "the later member must still be destroyed after the pause"
    );
    assert_eq!(
        destroyed_events(&outcome),
        1,
        "only the genuinely destroyed member emits CreatureDestroyed"
    );
    assert_eq!(
        zone_changed_for(&outcome, &[shielded, second]),
        vec![second]
    );
    assert_eq!(
        effect_resolved_events(&outcome),
        1,
        "the population completes once after the pause"
    );
}

/// D5: a targeted multi-destroy (`Hex`) whose first target pauses still settles
/// every later target.
#[test]
fn d5_targeted_multi_destroy_settles_every_target() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shielded = {
        let mut builder = scenario.add_creature(P0, "Shielded One", 2, 2);
        let id = builder.id();
        builder.with_replacement_definition(regeneration_shield());
        id
    };
    scenario.with_counter(shielded, CounterType::Shield, 1);
    let mut targets = vec![shielded];
    for index in 0..5 {
        targets.push(
            scenario
                .add_creature(P0, &format!("Target {index}"), 2, 2)
                .id(),
        );
    }
    let hex = scenario
        .add_spell_to_hand_from_oracle(P0, "Hex", false, HEX)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();
    let outcome = runner
        .cast(hex)
        .target_objects(&targets)
        .replacement_choice(0)
        .resolve();

    assert_eq!(zone_of(&outcome, shielded), Zone::Battlefield);
    for target in &targets[1..] {
        assert_eq!(
            zone_of(&outcome, *target),
            Zone::Graveyard,
            "no later target may be stranded by the first pause"
        );
    }
    assert_eq!(destroyed_events(&outcome), 5);
}

/// C1: a mass exile settles every creature and records the admitted count.
#[test]
fn c1_mass_change_zone_exiles_every_member() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    let c = scenario.add_creature(P0, "Bear C", 2, 2).id();
    let judgment = scenario
        .add_spell_to_hand_from_oracle(P0, "Final Judgment", false, FINAL_JUDGMENT)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();
    let outcome = runner.cast(judgment).resolve();

    for id in [a, b, c] {
        assert_eq!(
            zone_of(&outcome, id),
            Zone::Exile,
            "every admitted ChangeZone member settles at the destination"
        );
    }
    assert_eq!(
        outcome.state().last_effect_count,
        Some(3),
        "the mass policy counts every non-abandoned member"
    );
    let mut mass_changes = zone_changed_for(&outcome, &[a, b, c]);
    mass_changes.sort_unstable();
    let mut expected_members = vec![a, b, c];
    expected_members.sort_unstable();
    assert_eq!(
        mass_changes, expected_members,
        "each member changes zone exactly once"
    );
    assert_eq!(effect_resolved_events(&outcome), 1);
}

/// C5: the targeted "that many" count comes from the actual arrivals.
#[test]
fn c5_targeted_change_zone_counts_actual_arrivals() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_artifact_from_oracle(
        P0,
        "Grafdigger's Cage",
        "Creature cards in graveyards and libraries can't enter the battlefield.\nPlayers can't cast spells from graveyards or libraries.",
    );
    let a = scenario.add_land_to_graveyard(P0, "Forest").id();
    let b = scenario.add_land_to_graveyard(P0, "Island").id();
    let c = scenario
        .add_creature_to_graveyard(P0, "Dryad Arbor", 1, 1)
        .as_land()
        .as_creature()
        .with_subtypes(vec!["Forest", "Dryad"])
        .from_oracle_text("(This land isn't a spell, it's affected by summoning sickness, and it has \"{T}: Add {G}.\")")
        .id();
    let regrowth = scenario
        .add_spell_to_hand_from_oracle(P0, "Vengeful Regrowth", false, VENGEFUL_REGROWTH)
        .with_mana_cost(ManaCost::zero())
        .id();

    let mut runner = scenario.build();
    let outcome = runner.cast(regrowth).target_objects(&[a, b, c]).resolve();

    for id in [a, b] {
        assert_eq!(
            zone_of(&outcome, id),
            Zone::Battlefield,
            "each targeted card arrives on the battlefield"
        );
        assert!(
            outcome.state().objects[&id].tapped,
            "Regrowth returns the land tapped"
        );
    }
    assert_eq!(zone_of(&outcome, c), Zone::Graveyard);
    assert!(
        zone_changed_for(&outcome, &[c]).is_empty(),
        "the Cage-blocked attempted return must not emit an arrival"
    );
    assert_eq!(
        outcome.state().last_effect_count,
        Some(2),
        "the targeted policy counts actual arrivals"
    );

    // CR 608.2c: only the two actual arrivals feed the printed token consumer;
    // Grafdigger's Cage prevents the land creature from entering.
    let tokens: Vec<ObjectId> = outcome
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            outcome.state().objects[id]
                .card_types
                .core_types
                .contains(&CoreType::Creature)
        })
        .collect();
    assert_eq!(
        tokens.len(),
        2,
        "\"Create that many ...\" creates one token per returned land"
    );
    for token in tokens {
        let object = &outcome.state().objects[&token];
        assert!(
            object.is_token,
            "the printed continuation creates real tokens"
        );
        // CR 111.2: the player creating the token owns and controls it.
        assert_eq!(object.owner, P0);
        assert_eq!(object.controller, P0);
        assert_eq!(
            object.color.as_slice(),
            &[engine::types::mana::ManaColor::Green]
        );
        assert_eq!(
            (
                object.power(Reader::Outside),
                object.toughness(Reader::Outside)
            ),
            (Some(4), Some(2)),
            "the tokens are 4/2"
        );
        for subtype in ["Plant", "Warrior"] {
            assert!(
                object
                    .card_types
                    .subtypes
                    .iter()
                    .any(|value| value == subtype),
                "the token is a {subtype}, got {:?}",
                object.card_types.subtypes
            );
        }
        assert!(
            object.keywords.contains(&Keyword::Reach),
            "the token has reach, got {:?}",
            object.keywords
        );
    }
    assert!(matches!(
        outcome.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(outcome.state().stack.is_empty());
    assert!(outcome.state().resolution_stack.is_empty());
}

/// Oracle texts used by the rows below (raw, as a player would read them).
const DAMNATION: &str = "Destroy all creatures. They can't be regenerated.";
const FUMIGATE: &str =
    "Destroy all creatures. You gain 1 life for each creature destroyed this way.";
// Infrastructure exception: only Rest in Peace's replacement line is needed;
// the preinstalled permanent never enters here, so its graveyard-exile trigger
// is intentionally omitted.
const REST_IN_PEACE: &str =
    "If a card or token would be put into a graveyard from anywhere, exile it instead.";
const RISE_OF_THE_DARK_REALMS: &str =
    "Put all creature cards from all graveyards onto the battlefield under your control.";
const MURDER: &str = "Destroy target creature.";
const GHOSTLY_FLICKER: &str =
    "Exile two target artifacts, creatures, and/or lands you control, then return those cards to the battlefield under your control.";

fn zero_cost_spell(scenario: &mut GameScenario, name: &str, oracle: &str) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, name, false, oracle)
        .with_mana_cost(ManaCost::zero())
        .id()
}

/// D2 (F9): regeneration shield, shield counter and `cant_regenerate` follow
/// their exact rules. A shield counter survives `Wrath` with the counter
/// consumed; `Damnation`'s `cant_regenerate` bypasses the regeneration shield.
#[test]
fn d2_prevention_controls_regen_shield_counter_and_cant_regenerate() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let regenerator = {
        let mut builder = scenario.add_creature(P0, "Drudge Skeletons", 1, 1);
        let id = builder.id();
        builder.with_replacement_definition(regeneration_shield());
        id
    };
    let shielded = scenario.add_creature(P0, "Boon Bear", 2, 2).id();
    scenario.with_counter(shielded, CounterType::Shield, 1);
    let plain = scenario.add_creature(P0, "Plain Bear", 2, 2).id();
    let wrath = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);

    let mut runner = scenario.build();
    let outcome = runner.cast(wrath).replacement_choice(0).resolve();

    assert_eq!(
        zone_of(&outcome, regenerator),
        Zone::Battlefield,
        "a regeneration shield prevents the destruction"
    );
    assert_eq!(
        zone_of(&outcome, shielded),
        Zone::Battlefield,
        "a shield counter replaces the destruction"
    );
    assert_eq!(
        outcome.state().objects[&shielded]
            .counters(Reader::Outside)
            .get(&CounterType::Shield)
            .copied()
            .unwrap_or_default(),
        0,
        "the shield counter is consumed"
    );
    assert_eq!(zone_of(&outcome, plain), Zone::Graveyard);
    assert_eq!(
        destroyed_events(&outcome),
        1,
        "only the genuinely destroyed member emits CreatureDestroyed"
    );

    // cant_regenerate bypasses the regeneration shield.
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let regenerator = {
        let mut builder = scenario.add_creature(P0, "Drudge Skeletons", 1, 1);
        let id = builder.id();
        builder.with_replacement_definition(regeneration_shield());
        id
    };
    let other = scenario.add_creature(P0, "Shielded Other", 2, 2).id();
    scenario.with_counter(other, CounterType::Shield, 1);
    let damnation = zero_cost_spell(&mut scenario, "Damnation", DAMNATION);
    let mut runner = scenario.build();
    let outcome = runner.cast(damnation).replacement_choice(0).resolve();
    assert_eq!(
        zone_of(&outcome, regenerator),
        Zone::Graveyard,
        "cant_regenerate bypasses only the regeneration shield"
    );
    assert_eq!(
        zone_of(&outcome, other),
        Zone::Battlefield,
        "cant_regenerate does not bypass a shield counter"
    );
    assert_eq!(
        outcome.state().objects[&other]
            .counters(Reader::Outside)
            .get(&CounterType::Shield)
            .copied()
            .unwrap_or_default(),
        0,
        "the shield counter is consumed"
    );
    assert_eq!(destroyed_events(&outcome), 1);
}

/// D2 (F9) Umbra control: a functioning Umbra armor Aura replaces the
/// destruction (CR 702.89a) without being regeneration, so it still applies to
/// a `cant_regenerate` destruction. The host survives, the Aura is destroyed,
/// and the host emits no `CreatureDestroyed`.
#[test]
fn d2_umbra_armor_prevents_destruction_even_with_cant_regenerate() {
    fn umbra_board(
        oracle: &str,
        name: &str,
    ) -> (GameState, Vec<GameEvent>, ObjectId, ObjectId, ObjectId) {
        let mut state = GameState::new_two_player(42);
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        let host = battlefield_creature(&mut state, 9_821, PlayerId(0), "Umbra Host");
        let plain = battlefield_creature(&mut state, 9_822, PlayerId(0), "Plain Bear");
        // Infrastructure exception: Hyena Umbra is the printed analogue. This
        // constructed Aura isolates umbra armor; its P/T and first strike grant
        // are irrelevant to the destruction boundary.
        let umbra = create_object(
            &mut state,
            CardId(9_823),
            PlayerId(0),
            "Hyena Umbra".to_string(),
            Zone::Battlefield,
        );
        {
            let aura = state.objects.get_mut(&umbra).unwrap();
            aura.card_types.core_types.push(CoreType::Enchantment);
            aura.card_types.subtypes.push("Aura".to_string());
            aura.keywords.push(Keyword::TotemArmor);
            aura.attached_to = Some(host.into());
        }
        state
            .objects
            .get_mut(&host)
            .unwrap()
            .attachments
            .push(umbra);
        let (ability, _source) = direct_spell_ability(&mut state, oracle, name, PlayerId(0));
        let mut events = Vec::new();
        resolve_ability_chain(&mut state, &ability, &mut events, 0)
            .expect("umbra control destruction resolves");
        (state, events, host, plain, umbra)
    }

    fn destroyed_for(events: &[GameEvent], id: ObjectId) -> usize {
        events
            .iter()
            .filter(|event| match event {
                GameEvent::CreatureDestroyed { object_id, .. } => *object_id == id,
                _ => false,
            })
            .count()
    }

    // Day of Judgment (no cant_regenerate): the Umbra replaces the destruction.
    let (state, events, host, plain, umbra) = umbra_board(DAY_OF_JUDGMENT, "Day of Judgment");
    assert_eq!(
        state.objects[&host].zone,
        Zone::Battlefield,
        "the Umbra armor Aura prevents the host's destruction"
    );
    assert_eq!(
        state.objects[&umbra].zone,
        Zone::Graveyard,
        "the Aura is destroyed instead"
    );
    assert_eq!(state.objects[&plain].zone, Zone::Graveyard);
    assert_eq!(
        destroyed_for(&events, host),
        0,
        "an outer-prevented member emits no CreatureDestroyed"
    );

    // Damnation (`cant_regenerate`): Umbra armor is not regeneration, so it
    // still replaces the destruction.
    let (state, events, host, plain, umbra) = umbra_board(DAMNATION, "Damnation");
    assert_eq!(
        state.objects[&host].zone,
        Zone::Battlefield,
        "cant_regenerate does not bypass Umbra armor"
    );
    assert_eq!(state.objects[&umbra].zone, Zone::Graveyard);
    assert_eq!(state.objects[&plain].zone, Zone::Graveyard);
    assert_eq!(destroyed_for(&events, host), 0);
}

/// D3b (F4/N1/N2): a member whose inner `ZoneChanged` is redirected back to
/// the battlefield is terminal `Remained`: no `ZoneChanged`, no occurrence,
/// yet exactly one `CreatureDestroyed` (outer approval, terminal not abandoned).
#[test]
fn d3b_redirected_back_member_is_remained_with_one_creature_destroyed() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let redirected = {
        let mut builder = scenario.add_creature(P0, "Returning Bear", 2, 2);
        let id = builder.id();
        // Infrastructure exception: no printed card performs this exact
        // Battlefield->Graveyard -> Battlefield substitution. Rest in Peace
        // is the nearest printed analogue: it redirects a graveyard-bound move
        // to exile instead; this synthetic destination exercises Remained.
        builder.with_replacement_definition(
            ReplacementDefinition::new(ReplacementEvent::Moved)
                .mode(ReplacementMode::Optional { decline: None })
                .valid_card(TargetFilter::SelfRef)
                .description("redirect back".to_string())
                .destination_zone(Zone::Graveyard)
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::ChangeZone {
                        actor: engine::types::ability::LibraryInstructionActor::Controller,
                        library_shuffle: Default::default(),
                        origin: None,
                        destination: Zone::Battlefield,
                        target: TargetFilter::Any,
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
                )),
        );
        id
    };
    let first = scenario.add_creature(P0, "First Bear", 2, 2).id();
    let second = scenario.add_creature(P0, "Second Bear", 2, 2).id();
    let day = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);

    let mut runner = scenario.build();
    let outcome = runner.cast(day).replacement_choice(0).resolve();

    assert_eq!(
        zone_of(&outcome, redirected),
        Zone::Battlefield,
        "the redirected-back member remains"
    );
    assert_eq!(zone_of(&outcome, first), Zone::Graveyard);
    assert_eq!(zone_of(&outcome, second), Zone::Graveyard);
    assert!(
        !outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, .. } if *object_id == redirected
        )),
        "a redirected-back Battlefield->Battlefield move emits no ZoneChanged"
    );
    let redirected_destroyed = outcome
        .events()
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::CreatureDestroyed { object_id, .. } if *object_id == redirected
            )
        })
        .count();
    assert_eq!(
        redirected_destroyed, 1,
        "outer destruction was approved, so the Remained member still emits one CreatureDestroyed"
    );
    assert_eq!(destroyed_events(&outcome), 3);
}

/// D4 (inner redirect to Exile): Rest in Peace replaces every inner
/// Graveyard move with Exile; `CreatureDestroyed` still fires once per member.
/// V2: occurrence order is announcement order and the single `EffectResolved`
/// follows every delivery.
#[test]
fn d4_rest_in_peace_redirects_every_inner_move_and_keeps_one_resolution() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    let c = scenario.add_creature(P0, "Bear C", 2, 2).id();
    scenario.add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE);
    let day = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);

    let mut runner = scenario.build();
    let outcome = runner.cast(day).resolve();

    for id in [a, b, c] {
        assert_eq!(
            zone_of(&outcome, id),
            Zone::Exile,
            "Rest in Peace redirects the inner zone change to exile"
        );
    }
    assert_eq!(
        destroyed_events(&outcome),
        3,
        "each destroyed member emits CreatureDestroyed once"
    );
    let zone_change_order: Vec<ObjectId> = outcome
        .events()
        .iter()
        .filter_map(|event| match event {
            // Only the admitted members witness the batch order; unrelated
            // events (the enchantment, the resolving spell card) are ignored.
            GameEvent::ZoneChanged { object_id, .. } if [a, b, c].contains(object_id) => {
                Some(*object_id)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        zone_change_order,
        vec![a, b, c],
        "V2: public occurrence order is announcement order"
    );
    let resolutions = outcome
        .events()
        .iter()
        .filter(|event| matches!(event, GameEvent::EffectResolved { .. }))
        .count();
    assert_eq!(resolutions, 1, "one resolution event for the population");
    let resolved_at = outcome
        .events()
        .iter()
        .position(|event| matches!(event, GameEvent::EffectResolved { .. }));
    let last_zone_changed = outcome
        .events()
        .iter()
        .enumerate()
        .filter(|(_, event)| {
            matches!(
                event,
                GameEvent::ZoneChanged { object_id, .. } if [a, b, c].contains(object_id)
            )
        })
        .map(|(index, _)| index)
        .max();
    assert!(
        matches!(
            (resolved_at, last_zone_changed),
            (Some(resolved), Some(changed)) if resolved > changed
        ),
        "V2: exactly one resolution event follows every delivery"
    );
}

/// D6 (Fumigate count): the tracked set is the destroyed members, so the
/// chained "gain 1 life for each creature destroyed this way" sees exactly 3
/// with one indestructible control left alone.
#[test]
fn d6_fumigate_counts_only_destroyed_members() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P0, "Bear A", 2, 2).id();
    let b = scenario.add_creature(P0, "Bear B", 2, 2).id();
    let c = scenario.add_creature(P0, "Bear C", 2, 2).id();
    let titan = scenario
        .add_creature(P0, "Adamant Titan", 3, 3)
        .indestructible()
        .id();
    let fumigate = zero_cost_spell(&mut scenario, "Fumigate", FUMIGATE);
    let life_before = 20;
    let mut runner = scenario.build();
    let outcome = runner.cast(fumigate).resolve();

    for id in [a, b, c] {
        assert_eq!(zone_of(&outcome, id), Zone::Graveyard);
    }
    assert_eq!(zone_of(&outcome, titan), Zone::Battlefield);
    assert_eq!(
        outcome.state().players[0].life,
        life_before + 3,
        "life gained equals the destroyed count, not the matched count"
    );
    assert_eq!(destroyed_events(&outcome), 3);
}

fn direct_spell_ability(
    state: &mut engine::types::game_state::GameState,
    oracle: &str,
    name: &str,
    controller: PlayerId,
) -> (ResolvedAbility, ObjectId) {
    let definition = parse_effect_chain(oracle, AbilityKind::Spell);
    let source = create_object(
        state,
        CardId(9_700 + state.objects.len() as u64),
        controller,
        name.to_string(),
        Zone::Stack,
    );
    let ability = build_resolved_from_def(&definition, source, controller);
    (ability, source)
}

fn battlefield_creature(
    state: &mut engine::types::game_state::GameState,
    card_id: u64,
    owner: PlayerId,
    name: &str,
) -> ObjectId {
    let id = create_object(
        state,
        CardId(card_id),
        owner,
        name.to_string(),
        Zone::Battlefield,
    );
    state
        .objects
        .get_mut(&id)
        .unwrap()
        .card_types
        .core_types
        .push(engine::types::card_type::CoreType::Creature);
    id
}

fn graveyard_creature(
    state: &mut engine::types::game_state::GameState,
    card_id: u64,
    owner: PlayerId,
    name: &str,
) -> ObjectId {
    let id = create_object(
        state,
        CardId(card_id),
        owner,
        name.to_string(),
        Zone::Graveyard,
    );
    state
        .objects
        .get_mut(&id)
        .unwrap()
        .card_types
        .core_types
        .push(engine::types::card_type::CoreType::Creature);
    id
}

/// D7 (Kaya's Wrath): life gain is the controller-owned destroyed count; an
/// opponent's creature dies without adding life, and an indestructible
/// controller creature is untouched.
#[test]
fn d7_kayas_wrath_gains_life_only_for_controller_owned_destroyed() {
    let mut state = engine::types::game_state::GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    let own_a = battlefield_creature(&mut state, 9_801, PlayerId(0), "Own A");
    let own_b = battlefield_creature(&mut state, 9_802, PlayerId(0), "Own B");
    let their = battlefield_creature(&mut state, 9_803, PlayerId(1), "Their Bear");
    // A controller-owned indestructible creature: it dies for nobody's count.
    let control = battlefield_creature(&mut state, 9_804, PlayerId(0), "Adamant Titan");
    state
        .objects
        .get_mut(&control)
        .unwrap()
        .keywords
        .push(Keyword::Indestructible);
    let (ability, _source) = direct_spell_ability(
        &mut state,
        "Destroy all creatures. You gain life equal to the number of creatures you controlled that were destroyed this way.",
        "Kaya's Wrath",
        PlayerId(0),
    );
    let life_before = state.players[0].life;
    let mut events = Vec::new();
    resolve_ability_chain(&mut state, &ability, &mut events, 0).unwrap();

    assert_eq!(state.objects[&own_a].zone, Zone::Graveyard);
    assert_eq!(state.objects[&own_b].zone, Zone::Graveyard);
    assert_eq!(
        state.objects[&their].zone,
        Zone::Graveyard,
        "the opponent's creature really died, so the count is discriminated"
    );
    assert_eq!(
        state.objects[&control].zone,
        Zone::Battlefield,
        "the indestructible control is a Remained member"
    );
    assert_eq!(
        state.players[0].life,
        life_before + 2,
        "only the caster's own DESTROYED creatures add life"
    );
}

/// D9 (negatives/residuals): a singleton target keeps the legacy path; an
/// indestructible target is `Remained` with no `CreatureDestroyed` and no
/// duplicate resolution event.
#[test]
fn d9_singleton_and_indestructible_negatives() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let victim = scenario.add_creature(P0, "Victim Bear", 2, 2).id();
    let murder = zero_cost_spell(&mut scenario, "Murder", MURDER);
    let mut runner = scenario.build();
    let outcome = runner.cast(murder).target_object(victim).resolve();
    assert_eq!(zone_of(&outcome, victim), Zone::Graveyard);
    assert_eq!(destroyed_events(&outcome), 1);

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let titan = scenario
        .add_creature(P0, "Adamant Titan", 3, 3)
        .indestructible()
        .id();
    let murder = zero_cost_spell(&mut scenario, "Murder", MURDER);
    let mut runner = scenario.build();
    let outcome = runner.cast(murder).target_object(titan).resolve();
    assert_eq!(
        zone_of(&outcome, titan),
        Zone::Battlefield,
        "an indestructible target remains"
    );
    assert_eq!(
        destroyed_events(&outcome),
        0,
        "no CreatureDestroyed for an indestructible singleton"
    );
    assert!(
        !outcome
            .state()
            .resolution_stack
            .iter()
            .any(|frame| matches!(
                frame,
                engine::types::resolution::ResolutionFrame::BatchDelivery(_)
            )),
        "a no-pause singleton is not admitted to the staged owner"
    );
}

/// C2 (mass battlefield entry): Rise of the Dark Realms returns every creature
/// card under the caster's control.
#[test]
fn c2_rise_of_the_dark_realms_returns_every_graveyard_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario
        .add_creature_to_graveyard(P0, "Grave Bear", 2, 2)
        .id();
    let b = scenario
        .add_creature_to_graveyard(P0, "Grave Elk", 3, 3)
        .id();
    let c = scenario
        .add_creature_to_graveyard(P1, "Their Beast", 4, 4)
        .id();
    let rise = zero_cost_spell(
        &mut scenario,
        "Rise of the Dark Realms",
        RISE_OF_THE_DARK_REALMS,
    );
    let mut runner = scenario.build();
    let outcome = runner.cast(rise).resolve();

    for id in [a, b, c] {
        assert_eq!(
            zone_of(&outcome, id),
            Zone::Battlefield,
            "the mass battlefield entry returns every creature card"
        );
        assert_eq!(
            outcome.state().objects[&id].controller,
            PlayerId(0),
            "all returned creatures enter under the caster's control"
        );
    }
}

/// C3 (targeted no-pause control): Ghostly Flicker exiles and returns two
/// permanents in one resolution with no replacement pause.
#[test]
fn c3_ghostly_flicker_returns_both_targets_without_a_pause() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario.add_creature(P0, "Flicker A", 2, 2).id();
    let b = scenario.add_creature(P0, "Flicker B", 2, 2).id();
    let flicker = zero_cost_spell(&mut scenario, "Ghostly Flicker", GHOSTLY_FLICKER);
    let mut runner = scenario.build();
    let outcome = runner.cast(flicker).target_objects(&[a, b]).resolve();

    for id in [a, b] {
        assert_eq!(
            zone_of(&outcome, id),
            Zone::Battlefield,
            "both flickered permanents return"
        );
    }
    // Flicker is two zone changes per permanent (exile, then return), so the
    // exact per-member occurrence count is the invariant, not a single event.
    let changes = zone_changed_for(&outcome, &[a, b]);
    assert_eq!(changes.len(), 4, "each member changes zone exactly twice");
    assert_eq!(changes.iter().filter(|id| **id == a).count(), 2);
    assert_eq!(changes.iter().filter(|id| **id == b).count(), 2);
}

/// C4 (targeted later-member pause): the first returned member pauses on its
/// own optional enter replacement; every later member still returns and the
/// admitted count stays the full population.
#[test]
fn c4_targeted_later_member_pause_keeps_every_return() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = {
        let mut builder = scenario.add_land_to_graveyard(P0, "Forest");
        let id = builder.id();
        // Infrastructure exception: Llanowar Reborn is the nearest printed
        // counter-on-entry land. This optional counter write isolates a pause
        // and an observable effect that Regrowth's printed tapped entry cannot produce.
        builder.with_replacement_definition(
            ReplacementDefinition::new(ReplacementEvent::Moved)
                .mode(ReplacementMode::Optional { decline: None })
                // CR 113.6h + CR 614.12: only the entrant's own replacement
                // functions while this source is still in the graveyard.
                .valid_card(TargetFilter::SelfRef)
                .destination_zone(Zone::Battlefield)
                .description("enters with a +1/+1 counter".to_string())
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::PutCounter {
                        target: TargetFilter::SelfRef,
                        counter_type: CounterType::Plus1Plus1,
                        count: QuantityExpr::Fixed { value: 1 },
                    },
                )),
        );
        id
    };
    let second = scenario.add_land_to_graveyard(P0, "Island").id();
    let third = scenario.add_land_to_graveyard(P0, "Mountain").id();
    let regrowth = zero_cost_spell(&mut scenario, "Vengeful Regrowth", VENGEFUL_REGROWTH);
    let mut runner = scenario.build();
    let pending = runner
        .cast(regrowth)
        .target_objects(&[first, second, third])
        .commit()
        .try_resolve()
        .expect("Regrowth reaches its first entry replacement");
    assert!(matches!(
        pending.final_waiting_for(),
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    assert!(pending.state().active_batch_delivery().is_some());
    for id in [first, second, third] {
        assert_eq!(pending.state().objects[&id].zone, Zone::Graveyard);
    }
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("accept the observed counter-on-entry replacement");
    let state = runner.state();

    for id in [first, second, third] {
        assert_eq!(
            state.objects[&id].zone,
            Zone::Battlefield,
            "no returned member may be stranded by the first pause"
        );
    }
    assert_eq!(
        state.objects[&first]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&1),
        "the accepted replacement, not Regrowth's tapped entry, added the counter"
    );
    assert!(
        state.objects[&first].tapped,
        "Regrowth still returns it tapped"
    );
    assert_eq!(
        state.last_effect_count,
        Some(3),
        "the admitted targeted population count survives the pause"
    );
    let tokens: Vec<_> = state
        .battlefield
        .iter()
        .map(|id| &state.objects[id])
        .filter(|object| object.is_token)
        .collect();
    assert_eq!(
        tokens.len(),
        3,
        "the printed that-many tail creates three tokens"
    );
    for token in tokens {
        assert_eq!(token.controller, PlayerId(0));
        assert_eq!(
            (
                token.power(Reader::Outside),
                token.toughness(Reader::Outside)
            ),
            (Some(4), Some(2))
        );
        assert!(token.keywords.contains(&Keyword::Reach));
    }
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
}

/// D8 (staged Destroy wire/save): a mass destruction paused at the staged
/// replacement boundary round-trips through the persisted wire and resumes to
/// the same final terminals. The pause carries the staged owner (operation,
/// group, cursor), not a legacy singleton boundary.
#[test]
fn d8_staged_destroy_pause_round_trips_and_resumes() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let shielded = {
        let mut builder = scenario.add_creature(P0, "Shielded Bear", 2, 2);
        let id = builder.id();
        builder.with_replacement_definition(regeneration_shield());
        id
    };
    scenario.with_counter(shielded, CounterType::Shield, 1);
    let plain = scenario.add_creature(P0, "Plain Bear", 2, 2).id();
    let day = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);

    let mut runner = scenario.build();
    let mut commit = runner.cast(day).commit();
    for _ in 0..6 {
        if matches!(
            commit.state().waiting_for,
            engine::types::game_state::WaitingFor::ReplacementChoice { .. }
        ) {
            break;
        }
        commit
            .act(engine::types::actions::GameAction::PassPriority)
            .expect("priority passes while the staged destruction resolves");
    }
    assert!(
        matches!(
            commit.state().waiting_for,
            engine::types::game_state::WaitingFor::ReplacementChoice { .. }
        ),
        "premise: the staged destruction parks on the first member's replacement"
    );
    // CR 616.1 + CR 101.4: the member being asked is the staged batch's
    // `asking` identity (the sweep cursor is past every member, since the plain
    // bear needed no choice and was approved in the sweep).
    assert!(
        commit.state().resolution_stack.iter().any(|frame| matches!(
            frame,
            engine::types::resolution::ResolutionFrame::BatchDelivery(batch)
                if batch.staged.as_ref().is_some_and(|staged| {
                    staged.asking.is_some_and(|asking| asking.object_id == shielded)
                        && staged.members.iter().any(|member| {
                            Some(member.identity) == staged.asking
                                && matches!(
                                    member.operation,
                                    engine::types::game_state::StagedMemberOperation::Destroy(_)
                                )
                        })
                })
        )),
        "the parked owner is the staged Destroy operation"
    );

    let wire = serde_json::to_value(PersistedGameState::capture(commit.state().clone()))
        .expect("staged destroy pause serializes");
    let mut restored = serde_json::from_value::<PersistedGameState>(wire)
        .expect("staged destroy wire decodes")
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .expect("staged destroy wire prepares")
        .finalize_immediately()
        .expect("staged destroy wire finalizes");
    assert!(matches!(
        restored.waiting_for,
        engine::types::game_state::WaitingFor::ReplacementChoice { .. }
    ));
    assert!(
        restored.resolution_stack.iter().any(|frame| matches!(
            frame,
            engine::types::resolution::ResolutionFrame::BatchDelivery(batch)
                if batch.staged.is_some()
        )),
        "the staged owner survives the wire"
    );

    apply_as_current(&mut restored, GameAction::ChooseReplacement { index: 0 })
        .expect("the restored staged destruction resumes");
    assert_eq!(
        restored.objects[&shielded].zone,
        Zone::Battlefield,
        "the chosen regeneration replacement is retained across the save"
    );
    assert_eq!(
        restored.objects[&plain].zone,
        Zone::Graveyard,
        "the later member is still destroyed after the restore"
    );
    assert!(matches!(restored.waiting_for, WaitingFor::Priority { .. }));
    assert!(restored.stack.is_empty());
    assert!(restored.resolution_stack.is_empty());
}

/// C9 (negatives): an empty mass population is a no-op with no synthetic
/// events, while a singleton keeps the legacy path (already pinned by D9).
#[test]
fn c9_empty_mass_population_is_a_no_op() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let judgment = zero_cost_spell(&mut scenario, "Final Judgment", FINAL_JUDGMENT);
    let mut runner = scenario.build();
    let outcome = runner.cast(judgment).resolve();

    assert!(
        !outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                from: Some(Zone::Battlefield),
                ..
            }
        )),
        "an empty population produces no battlefield zone change"
    );
    assert_eq!(destroyed_events(&outcome), 0);
    assert_eq!(effect_resolved_events(&outcome), 1);
    assert_eq!(zone_of(&outcome, judgment), Zone::Graveyard);
    assert!(matches!(
        outcome.state().waiting_for,
        engine::types::game_state::WaitingFor::Priority { .. }
    ));
}

/// C11 (random-order library, F19/N9): a mass bottom placement with
/// `random_order` writes the requested placement, produces no arrangement
/// prompt, and leaves the sentinels above the moved cards.
/// Infrastructure exception: Junktroller is the nearest printed
/// graveyard-to-library-bottom move. This constructed mass/random-order
/// combination isolates placement; it is not Junktroller's full ability.
#[test]
fn c11_random_order_bottom_placement_has_no_prompt_and_exact_region() {
    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    let sentinel_a = create_object(
        &mut state,
        CardId(9_901),
        PlayerId(0),
        "Sentinel A".into(),
        Zone::Library,
    );
    let sentinel_b = create_object(
        &mut state,
        CardId(9_902),
        PlayerId(0),
        "Sentinel B".into(),
        Zone::Library,
    );
    let a = create_object(
        &mut state,
        CardId(9_903),
        PlayerId(0),
        "Card A".into(),
        Zone::Graveyard,
    );
    let b = create_object(
        &mut state,
        CardId(9_904),
        PlayerId(0),
        "Card B".into(),
        Zone::Graveyard,
    );
    let c = create_object(
        &mut state,
        CardId(9_905),
        PlayerId(0),
        "Card C".into(),
        Zone::Graveyard,
    );
    let ability = ResolvedAbility::new(
        Effect::ChangeZoneAll {
            actor: engine::types::ability::LibraryInstructionActor::Controller,
            origin: Some(Zone::Graveyard),
            destination: Zone::Library,
            target: TargetFilter::Any,
            enters_under: None,
            enter_tapped: EtbTapState::Unspecified,
            enters_attacking: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            library_position: Some(engine::types::ability::LibraryPosition::Bottom),
            library_shuffle: LibraryShuffleMode::TerminalShuffle,
            random_order: true,
            host_restriction: None,
        },
        vec![],
        ObjectId(9_900),
        PlayerId(0),
    );
    let mut events = Vec::new();
    resolve_all(&mut state, &ability, &mut events).expect("random mass placement resolves");

    assert!(
        matches!(
            state.waiting_for,
            engine::types::game_state::WaitingFor::Priority { .. }
        ),
        "a random-order placement produces no arrangement prompt"
    );
    let library = &state.players[0].library;
    assert_eq!(library.len(), 5);
    assert_eq!(&library[0], &sentinel_a, "sentinels stay on top in order");
    assert_eq!(&library[1], &sentinel_b);
    let bottom: std::collections::HashSet<ObjectId> = library.iter().skip(2).copied().collect();
    assert_eq!(
        bottom,
        [a, b, c]
            .into_iter()
            .collect::<std::collections::HashSet<_>>(),
        "the moved cards occupy the bottom region exactly once each"
    );
    assert_eq!(state.last_effect_count, Some(3));
}

/// C2 (structural counter/profile row, labelled infrastructure): a mass
/// graveyard→battlefield return applies the effect's entry counters and
/// face-down profile to every member exactly once, under the caster, and the
/// pre-entry Devour/ChangeZone snapshot is cleared after the synchronous
/// population.
#[test]
fn c2_structural_mass_entry_applies_counters_and_profile_once() {
    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    let a = graveyard_creature(&mut state, 9_831, PlayerId(0), "Grave A");
    let b = graveyard_creature(&mut state, 9_832, PlayerId(0), "Grave B");
    let source = create_object(
        &mut state,
        CardId(9_830),
        PlayerId(0),
        "Rise".to_string(),
        Zone::Battlefield,
    );
    let ability = ResolvedAbility::new(
        Effect::ChangeZoneAll {
            actor: engine::types::ability::LibraryInstructionActor::Controller,
            origin: Some(Zone::Graveyard),
            destination: Zone::Battlefield,
            target: TargetFilter::Any,
            enters_under: Some(ControllerRef::You),
            enter_tapped: EtbTapState::Unspecified,
            enters_attacking: false,
            enter_with_counters: vec![(CounterType::Plus1Plus1, QuantityExpr::Fixed { value: 1 })],
            conditional_enter_with_counters: vec![],
            face_down_profile: Some(FaceDownProfile::vanilla_2_2()),
            library_position: None,
            library_shuffle: LibraryShuffleMode::TerminalShuffle,
            random_order: false,
            host_restriction: None,
        },
        vec![],
        source,
        PlayerId(0),
    );
    let mut events = Vec::new();
    resolve_all(&mut state, &ability, &mut events).expect("the mass entry resolves");

    for id in [a, b] {
        assert_eq!(
            state.objects[&id].zone,
            Zone::Battlefield,
            "every member enters"
        );
        assert_eq!(
            state.objects[&id].controller,
            PlayerId(0),
            "the effect's controller override applies to every member"
        );
        assert_eq!(
            state.objects[&id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or_default(),
            1,
            "the entry counter applies exactly once"
        );
        assert!(
            state.objects[&id].face_down,
            "the effect's face-down profile applies to every member"
        );
    }
    assert_eq!(state.last_effect_count, Some(2));
    assert!(
        state.active_change_zone_frame().is_none(),
        "the pre-entry Devour/ChangeZone snapshot is cleared once"
    );
}

/// C13a (N6/N11/N12): the mass-only hand-exile counter counts only members
/// whose terminal is `Moved` and whose applied event was Hand→Exile. A mass
/// member that remains (a token outside the battlefield, CR 111.8) does not
/// count; a targeted Hand→Exile twin never increments the mass counter.
/// Infrastructure exception: Memory Jar is the nearest printed mass hand-exile
/// instruction. These direct resolver fixtures isolate its moved-member ledger,
/// omitting face-down delivery, drawing and the delayed return.
#[test]
fn c13a_mass_hand_exile_counts_only_moved_members() {
    fn hand_card(state: &mut GameState, card: u64, name: &str) -> ObjectId {
        create_object(
            state,
            CardId(card),
            PlayerId(0),
            name.to_string(),
            Zone::Hand,
        )
    }

    fn mass_hand_exile(source: ObjectId) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::ChangeZoneAll {
                actor: engine::types::ability::LibraryInstructionActor::Controller,
                origin: Some(Zone::Hand),
                destination: Zone::Exile,
                target: TargetFilter::Any,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                library_position: None,
                library_shuffle: LibraryShuffleMode::TerminalShuffle,
                random_order: false,
                host_restriction: None,
            },
            vec![],
            source,
            PlayerId(0),
        )
    }

    // One moved card and one token that cannot change zones.
    let mut state = GameState::new_two_player(42);
    let moved = hand_card(&mut state, 9_851, "Moved Hand Card");
    let stayed = hand_card(&mut state, 9_852, "Token In Hand");
    state.objects.get_mut(&stayed).unwrap().is_token = true;
    let source = create_object(
        &mut state,
        CardId(9_850),
        PlayerId(0),
        "Exile effect".to_string(),
        Zone::Battlefield,
    );
    state.exiled_from_hand_this_resolution = 0;
    let mut events = Vec::new();
    resolve_all(&mut state, &mass_hand_exile(source), &mut events)
        .expect("the mass hand exile resolves");
    assert_eq!(state.objects[&moved].zone, Zone::Exile);
    assert_eq!(
        state.objects[&stayed].zone,
        Zone::Hand,
        "the token outside the battlefield stays put (Remained)"
    );
    assert_eq!(
        state.exiled_from_hand_this_resolution, 1,
        "only the Moved Hand→Exile member increments the counter"
    );
    assert_eq!(
        state.last_effect_count,
        Some(2),
        "the mass policy counts every non-abandoned member"
    );

    // Both-moved control: two real hand cards count 2.
    let mut state = GameState::new_two_player(42);
    let a = hand_card(&mut state, 9_853, "Hand A");
    let b = hand_card(&mut state, 9_854, "Hand B");
    let source = create_object(
        &mut state,
        CardId(9_855),
        PlayerId(0),
        "Exile effect".to_string(),
        Zone::Battlefield,
    );
    state.exiled_from_hand_this_resolution = 0;
    let mut events = Vec::new();
    resolve_all(&mut state, &mass_hand_exile(source), &mut events)
        .expect("the both-moved mass hand exile resolves");
    assert_eq!(state.objects[&a].zone, Zone::Exile);
    assert_eq!(state.objects[&b].zone, Zone::Exile);
    assert_eq!(
        state.exiled_from_hand_this_resolution, 2,
        "the both-moved control counts both"
    );

    // Targeted twin: the mass-only gate keeps `count_hand_exile` false, so the
    // targeted Hand→Exile population never increments the counter.
    let mut state = GameState::new_two_player(42);
    let c = hand_card(&mut state, 9_856, "Targeted A");
    let d = hand_card(&mut state, 9_857, "Targeted B");
    let source = create_object(
        &mut state,
        CardId(9_858),
        PlayerId(0),
        "Targeted exile".to_string(),
        Zone::Battlefield,
    );
    state.exiled_from_hand_this_resolution = 0;
    let ability = ResolvedAbility::new(
        Effect::ChangeZone {
            actor: engine::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: Some(Zone::Hand),
            destination: Zone::Exile,
            target: TargetFilter::Any,
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        },
        vec![TargetRef::Object(c), TargetRef::Object(d)],
        source,
        PlayerId(0),
    );
    let mut events = Vec::new();
    engine::game::effects::change_zone::resolve(&mut state, &ability, &mut events)
        .expect("the targeted hand exile resolves");
    assert_eq!(state.objects[&c].zone, Zone::Exile);
    assert_eq!(state.objects[&d].zone, Zone::Exile);
    assert_eq!(
        state.exiled_from_hand_this_resolution, 0,
        "a targeted Hand→Exile population is not the mass counter's producer"
    );
}

/// C10 (targeted paused pins): the paused targeted population settles with the
/// admitted count and the exact moved ledger in announcement order (the defect
/// was an empty ledger from the battlefield-only occurrence projection).
/// Infrastructure exception: Vengeful Regrowth is the printed analogue; this
/// return-only fixture isolates the ledger before its printed token consumer.
#[test]
fn c10_paused_targeted_population_pins_count_and_moved_ledger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let first = {
        let mut builder = scenario.add_land_to_graveyard(P0, "Forest");
        let id = builder.id();
        // Infrastructure exception: Temple Garden is the nearest printed
        // as-enters choice; this optional tap write isolates the pause.
        builder.with_replacement_definition(
            ReplacementDefinition::new(ReplacementEvent::Moved)
                .mode(ReplacementMode::Optional { decline: None })
                // CR 113.6h + CR 614.12: the graveyard source modifies only its own entry.
                .valid_card(TargetFilter::SelfRef)
                .destination_zone(Zone::Battlefield)
                .description("enters tapped".to_string())
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::SetTapState {
                        target: TargetFilter::SelfRef,
                        scope: engine::types::ability::EffectScope::Single,
                        state: phase_ast::types::ability::TapStateChange::Tap,
                    },
                )),
        );
        id
    };
    let second = scenario.add_land_to_graveyard(P0, "Island").id();
    let third = scenario.add_land_to_graveyard(P0, "Mountain").id();
    let regrowth = zero_cost_spell(
        &mut scenario,
        "Vengeful Regrowth",
        VENGEFUL_REGROWTH_RETURN_ONLY,
    );
    let mut runner = scenario.build();
    let pending = runner
        .cast(regrowth)
        .target_objects(&[first, second, third])
        .commit()
        .try_resolve()
        .expect("the return-only population reaches its entry replacement");
    assert!(matches!(
        pending.final_waiting_for(),
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    assert!(pending.state().active_batch_delivery().is_some());
    let completion = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("answer the observed targeted entry replacement");
    let state = runner.state();

    assert_eq!(state.last_effect_count, Some(3));
    assert_eq!(
        state.last_zone_changed_ids,
        vec![first, second, third],
        "the moved ledger is the actual moved members in announcement order"
    );
    assert_eq!(
        pending
            .events()
            .iter()
            .chain(&completion.events)
            .filter(|event| matches!(event, GameEvent::EffectResolved { .. }))
            .count(),
        1
    );
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
}

/// C10 (mass paused pins): a paused mass population uses the non-abandoned
/// count (not the arrival subset) and writes the full moved ledger.
#[test]
fn c10_paused_mass_population_pins_non_abandoned_count_and_ledger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let a = scenario
        .add_creature_to_graveyard(P0, "Grave Bear", 2, 2)
        .id();
    let b = scenario
        .add_creature_to_graveyard(P0, "Grave Elk", 2, 2)
        .id();
    let c = scenario
        .add_creature_to_graveyard(P0, "Grave Wolf", 2, 2)
        .id();
    let pauser = {
        let mut builder = scenario.add_creature_to_graveyard(P0, "Grave Pauser", 2, 2);
        let id = builder.id();
        // Infrastructure exception: Temple Garden is the nearest printed
        // as-enters choice; this optional tap write isolates the pause.
        builder.with_replacement_definition(
            ReplacementDefinition::new(ReplacementEvent::Moved)
                .mode(ReplacementMode::Optional { decline: None })
                // CR 113.6h + CR 614.12: the graveyard source modifies only its own entry.
                .valid_card(TargetFilter::SelfRef)
                .destination_zone(Zone::Battlefield)
                .description("enters tapped".to_string())
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    Effect::SetTapState {
                        target: TargetFilter::SelfRef,
                        scope: engine::types::ability::EffectScope::Single,
                        state: phase_ast::types::ability::TapStateChange::Tap,
                    },
                )),
        );
        id
    };
    let rise = zero_cost_spell(
        &mut scenario,
        "Rise of the Dark Realms",
        RISE_OF_THE_DARK_REALMS,
    );
    let mut runner = scenario.build();
    let pending = runner
        .cast(rise)
        .commit()
        .try_resolve()
        .expect("the mass return population reaches its entry replacement");
    assert!(matches!(
        pending.final_waiting_for(),
        WaitingFor::ReplacementChoice { player: P0, .. }
    ));
    assert!(pending.state().active_batch_delivery().is_some());
    let completion = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("answer the observed mass entry replacement");
    let state = runner.state();

    assert_eq!(
        state.last_effect_count,
        Some(4),
        "the paused mass policy counts every non-abandoned member"
    );
    let mut ledger = state.last_zone_changed_ids.clone();
    ledger.sort_unstable();
    let mut expected = vec![a, b, c, pauser];
    expected.sort_unstable();
    assert_eq!(
        ledger, expected,
        "the paused mass ledger holds every moved member"
    );
    assert_eq!(
        pending
            .events()
            .iter()
            .chain(&completion.events)
            .filter(|event| matches!(event, GameEvent::EffectResolved { .. }))
            .count(),
        1
    );
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
}

/// C12 (F6): a `forward_result` ChangeZone over two members pauses on the first
/// member's entry replacement. The marker records the staged group; after
/// settlement the chained referent is bound to the exact battlefield arrivals.
/// Infrastructure exception: Necrotic Plague is the nearest printed
/// `forward_result` producer, lowered by
/// `assembly.rs::stamp_forward_result_on_battlefield_attach_return`.
/// It returns one Aura attached to the chosen creature; no printed card in the
/// reviewed corpus forwards this two-member population. This row constructs a
/// `ResolvedAbility` and drives `resolve_ability_chain` to isolate the real
/// `settle_forwarded_zone_result` consumer and marker retirement, not to claim
/// a public full-card witness. Public ChangeZone completion producers are
/// covered by C1, C5 and C10.
#[test]
fn c12_forwarded_zone_result_binds_staged_arrivals_after_pause() {
    fn graveyard_creature(
        state: &mut GameState,
        card_id: u64,
        owner: PlayerId,
        name: &str,
    ) -> ObjectId {
        let id = create_object(
            state,
            CardId(card_id),
            owner,
            name.to_string(),
            Zone::Graveyard,
        );
        state
            .objects
            .get_mut(&id)
            .unwrap()
            .card_types
            .core_types
            .push(engine::types::card_type::CoreType::Creature);
        id
    }
    fn install_replacement(state: &mut GameState, id: ObjectId, def: ReplacementDefinition) {
        let object = state.objects.get_mut(&id).unwrap();
        object.replacement_definitions.push(def.clone());
        std::sync::Arc::make_mut(&mut object.base_replacement_definitions).push(def);
    }

    let mut state = GameState::new_two_player(42);
    state.active_player = PlayerId(0);
    state.priority_player = PlayerId(0);
    let a = graveyard_creature(&mut state, 9_841, PlayerId(0), "Return A");
    let b = graveyard_creature(&mut state, 9_842, PlayerId(0), "Return B");
    install_replacement(
        &mut state,
        a,
        ReplacementDefinition::new(ReplacementEvent::Moved)
            .mode(ReplacementMode::Optional { decline: None })
            .valid_card(TargetFilter::SelfRef)
            .destination_zone(Zone::Battlefield)
            // Infrastructure exception: Temple Garden is the nearest printed
            // as-enters choice; this optional tap write isolates the pause.
            .description("enters tapped".to_string())
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::SetTapState {
                    target: TargetFilter::SelfRef,
                    scope: engine::types::ability::EffectScope::Single,
                    state: phase_ast::types::ability::TapStateChange::Tap,
                },
            )),
    );
    let source = create_object(
        &mut state,
        CardId(9_840),
        PlayerId(0),
        "Return spell".to_string(),
        Zone::Battlefield,
    );
    let mut ability = ResolvedAbility::new(
        Effect::ChangeZone {
            actor: engine::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: Some(Zone::Graveyard),
            destination: Zone::Battlefield,
            target: TargetFilter::Any,
            owner_library: false,
            enter_transformed: false,
            enters_under: None,
            enter_tapped: EtbTapState::Unspecified,
            enters_attacking: false,
            up_to: false,
            enter_with_counters: vec![],
            conditional_enter_with_counters: vec![],
            face_down_profile: None,
            enters_modified_if: None,
        },
        vec![TargetRef::Object(a), TargetRef::Object(b)],
        source,
        PlayerId(0),
    );
    ability.forward_result = true;
    ability.sub_ability = Some(Box::new(ResolvedAbility::new(
        Effect::PutCounter {
            target: TargetFilter::ParentTarget,
            counter_type: CounterType::Plus1Plus1,
            count: QuantityExpr::Fixed { value: 1 },
        },
        vec![],
        source,
        PlayerId(0),
    )));

    let mut events = Vec::new();
    resolve_ability_chain(&mut state, &ability, &mut events, 0).expect("the forwarded move pauses");
    assert!(matches!(
        state.waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    let group_id = state
        .active_batch_delivery()
        .expect("the staged owner is parked")
        .logical_zone_change_group
        .logical_group_id;
    use engine::types::resolution::ResolutionFrame;

    let marker = state
        .resolution_stack
        .iter()
        .find_map(|frame| match frame {
            ResolutionFrame::AbilityContinuation(frame) => frame
                .pending
                .chain
                .context
                .pending_forwarded_zone_result
                .as_ref(),
            _ => None,
        })
        .expect("the staged batch parks the dependent result");
    assert_eq!(
        marker.group,
        Some(group_id),
        "the marker records the staged group"
    );
    assert_eq!(
        marker.producer, source,
        "the marker is bound to the resolving producer"
    );

    let mut resumed = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
        .expect("the entry replacement resolves");
    events.append(&mut resumed.events);

    for id in [a, b] {
        assert_eq!(state.objects[&id].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or_default(),
            1,
            "the chained referent sees the exact battlefield arrivals"
        );
    }
    assert!(
        !state.resolution_stack.iter().any(|frame| matches!(
            frame,
            ResolutionFrame::AbilityContinuation(frame)
                if frame.pending.chain.context.pending_forwarded_zone_result.is_some()
        )),
        "settlement clears the pending marker"
    );
    // The forwarded population emits exactly one `ChangeZone` resolution at
    // settlement. The chained `PutCounter` node then emits its own, separate
    // `EffectResolved`; counting all kinds double-counts the chain, which is
    // why this row scopes to the population's own kind.
    let change_zone_index = events.iter().position(|event| {
        matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::ChangeZone,
                source_id,
                ..
            } if *source_id == source
        )
    });
    assert!(
        change_zone_index.is_some(),
        "the forwarded population emits its ChangeZone resolution"
    );
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::ChangeZone,
                    ..
                }
            ))
            .count(),
        1,
        "one ChangeZone resolution event for the whole forwarded population"
    );
    let counter_index = events.iter().position(|event| {
        matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::PutCounter,
                ..
            }
        )
    });
    assert!(
        counter_index.is_some_and(|index| index > change_zone_index.unwrap()),
        "the chained counter node resolves after the population's single event"
    );
}

/// CR 401.4 + CR 730.3a: the owner chooses both the numbered
/// position and the private order of the departing merged permanent's cards.
#[test]
fn deem_inferior_mutated_owner_orders_components_second_from_top() {
    const DEEM_INFERIOR: &str = "This spell costs {1} less to cast for each card you've drawn this turn.\nThe owner of target nonland permanent puts it into their library second from the top or on the bottom.";
    for reverse in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(P1, &["L0", "L1", "L2"]);
        let host = scenario
            .add_creature(P1, "Host", 2, 2)
            .controlled_by(P0)
            .id();
        let rider = scenario.add_creature_to_hand(P1, "Rider", 3, 3).id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Deem Inferior", false, DEEM_INFERIOR)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();
        // Infrastructure exception: this direct merge stands in for Gemrazer's
        // public Mutate cast; this row isolates the departing components' order.
        engine::game::merge::merge_object_onto(
            runner.state_mut(),
            rider,
            host,
            engine::game::merge::MergeSide::Bottom,
            &mut Vec::new(),
        );
        let sentinels: Vec<_> = runner.state().library_of(P1).iter().copied().collect();
        runner.cast(spell).target_objects(&[host]).commit();
        for _ in 0..16 {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::TopOrBottomChoice { .. }
            ) {
                break;
            }
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            runner
                .act(GameAction::PassPriority)
                .expect("resolve Deem Inferior");
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TopOrBottomChoice {
                player: P1,
                object_id,
                top_position: engine::types::ability::LibraryPosition::NthFromTop { n: 2 },
            } if object_id == host
        ));
        runner
            .act(GameAction::ChooseTopOrBottom { top: true })
            .expect("P1 chooses second from top");
        match &runner.state().waiting_for {
            WaitingFor::DigRestSplitChoice {
                player,
                library_owner,
                cards,
                top_count,
                scope,
                ..
            } => {
                assert_eq!(
                    (*player, *library_owner),
                    (P1, P1),
                    "P0 never arranges P1's cards"
                );
                assert_eq!(*scope, engine::types::ability::DigRestSplitScope::OrderOnly);
                assert_eq!(*top_count, 2, "the UI presents the numbered block top-down");
                let mut offered = cards.clone();
                offered.sort_unstable();
                let mut expected = vec![host, rider];
                expected.sort_unstable();
                assert_eq!(offered, expected);
            }
            other => panic!("expected P1's component order, got {other:?}"),
        }
        let order = if reverse {
            [rider, host]
        } else {
            [host, rider]
        };
        runner
            .act(GameAction::SelectCards {
                cards: order.to_vec(),
            })
            .expect("P1 submits the component permutation");
        assert_eq!(
            runner
                .state()
                .library_of(P1)
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            [sentinels[0], order[0], order[1], sentinels[1], sentinels[2]]
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().stack.is_empty());
        assert!(runner.state().resolution_stack.is_empty());
    }
}

/// CR 401.7: a nonmerged tuck has no ordering prompt and uses the exact
/// numbered slot, including the short-library clamp.
#[test]
fn tricksters_stratagem_nonmerged_exact_nth_slot() {
    const TRICKSTERS_STRATAGEM: &str = "The owner of target creature an opponent controls puts it into their library second from the top or on the bottom. Then up to one target creature you control connives. (Draw a card, then discard a card. If you discarded a nonland card, put a +1/+1 counter on that creature.)";
    for fillers in [&["L0", "L1"][..], &["L0"][..]] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        scenario.with_library_top(P1, fillers);
        scenario.with_library_top(P0, &["Caster Filler"]);
        let victim = scenario.add_creature(P1, "Opposing Creature", 2, 2).id();
        let conniver = scenario.add_creature(P0, "Own Creature", 2, 2).id();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Trickster's Stratagem", false, TRICKSTERS_STRATAGEM)
            .with_mana_cost(ManaCost::zero())
            .id();
        let mut runner = scenario.build();
        let sentinels: Vec<_> = runner.state().library_of(P1).iter().copied().collect();
        // FU-3: declining this optional slot has a separate existing defect.
        // Selecting P0's legal creature keeps its connive out of P1's library.
        runner
            .cast(spell)
            .target_objects(&[victim, conniver])
            .commit();
        for _ in 0..16 {
            if matches!(
                runner.state().waiting_for,
                WaitingFor::TopOrBottomChoice { .. }
            ) {
                break;
            }
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { .. }
            ));
            runner
                .act(GameAction::PassPriority)
                .expect("resolve Trickster's Stratagem");
        }
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::TopOrBottomChoice { player: P1, .. }
        ));
        let result = runner
            .act(GameAction::ChooseTopOrBottom { top: true })
            .expect("P1 chooses second from top");
        let mut expected = sentinels.clone();
        expected.insert(1, victim);
        assert_eq!(
            runner
                .state()
                .library_of(P1)
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            expected,
            "L0 is never drawn by P0's connive"
        );
        assert!(
            result.events.iter().any(|event| matches!(
                event,
                GameEvent::EffectResolved { kind: EffectKind::Connive, source_id, .. }
                    if *source_id == conniver
            )),
            "the printed continuation connived P0's creature"
        );
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "no arrangement or connive choice remains: {:?}",
            runner.state().waiting_for
        );
        assert!(runner.state().stack.is_empty());
        assert!(runner.state().resolution_stack.is_empty());
    }
}

fn destroy_with_surviving_owner_and_opposing_chooser(
    name: &str,
    oracle: &str,
    spell_type: CoreType,
) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(p2, "Grizzly Bears", 2, 2).id();
    scenario.with_counter(host, CounterType::Shield, 1);
    let sibling = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let control = scenario
        .add_enchantment_from_oracle(
            P1,
            "Mind Control",
            "Enchant creature\nYou control enchanted creature.",
        )
        .with_subtypes(vec!["Aura"])
        .id();
    let umbra = scenario
        .add_enchantment_from_oracle(
            p2,
            "Hyena Umbra",
            "Enchant creature\nEnchanted creature gets +1/+1 and has first strike.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)",
        )
        .with_subtypes(vec!["Aura"])
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, spell_type == CoreType::Instant, oracle)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    // Infrastructure exception: preattach the full-Oracle Auras in place of
    // casting them, isolating the public destruction/concession handoff.
    engine::game::effects::attach::attach_to(runner.state_mut(), control, host);
    engine::game::effects::attach::attach_to(runner.state_mut(), umbra, host);
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&host].controller, P1);
    (runner, host, sibling, spell, umbra)
}

/// CR 800.4a + CR 616.1: after Mind Control leaves, the surviving controller
/// must answer the interrupted Destroy consultation. CR 122.1c: choosing the
/// shield spends it; merely skipping the member would leave both protections.
#[test]
fn staged_destroy_reasks_the_surviving_controller_and_resolves_the_rest() {
    let p2 = PlayerId(2);
    let (mut runner, host, sibling, wrath, umbra) =
        destroy_with_surviving_owner_and_opposing_chooser(
            "Day of Judgment",
            DAY_OF_JUDGMENT,
            CoreType::Sorcery,
        );
    let pending = runner.cast(wrath).commit().try_resolve().unwrap();
    assert!(matches!(
        pending.final_waiting_for(),
        WaitingFor::ReplacementChoice { player: P1, .. }
    ));
    assert!(runner.state().active_batch_delivery().is_some());
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    let wire = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the surviving controller's unanswered consultation serializes");
    let restored = serde_json::from_value::<PersistedGameState>(wire)
        .expect("the reasked consultation decodes")
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .expect("the reasked consultation prepares")
        .finalize_immediately()
        .expect("the reasked consultation finalizes");
    for mut runner in [runner, GameRunner::from_state(restored)] {
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "the surviving controller must choose: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*player, p2);
        assert_eq!(candidates.len(), 2);
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == umbra));
        let shield = candidates
            .iter()
            .position(|candidate| candidate.source_id == host)
            .expect("the host's shield is offered separately from the surviving Aura");
        assert_eq!(runner.state().objects[&host].controller, p2);
        assert_eq!(runner.state().objects[&sibling].zone, Zone::Battlefield);
        assert!(runner.state().pending_replacement.is_some());
        runner
            .state()
            .resolution_stack
            .validate_at_rest(&runner.state().waiting_for)
            .expect("the new controller's unanswered choice is a valid boundary");
        let result = runner
            .act(GameAction::ChooseReplacement { index: shield })
            .expect("the surviving controller chooses its shield");
        let state = runner.state();
        assert_eq!(state.objects[&host].zone, Zone::Battlefield);
        assert_eq!(
            state.objects[&host]
                .counters(Reader::Outside)
                .get(&CounterType::Shield)
                .copied()
                .unwrap_or(0),
            0,
            "the actual replacement consumes the shield rather than skipping destruction"
        );
        assert_eq!(state.objects[&umbra].zone, Zone::Battlefield);
        assert_eq!(state.objects[&sibling].zone, Zone::Graveyard);
        assert_eq!(state.objects[&wrath].zone, Zone::Graveyard);
        assert_eq!(
            result
                .events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::CreatureDestroyed { object_id, .. } if *object_id == sibling
                ))
                .count(),
            1
        );
        assert!(!result.events.iter().any(|event| matches!(
            event,
            GameEvent::CreatureDestroyed { object_id, .. } if *object_id == host
        )));
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(state.pending_replacement.is_none());
        assert!(state.stack.is_empty());
        assert!(state.resolution_stack.is_empty());
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .expect("answering the replacement completes the whole population");
    }
}

/// CR 616.1: the same population must retain its live controller's choice,
/// not skip the protected member before the chooser answers.
#[test]
fn staged_destroy_keeps_the_choice_when_its_chooser_does_not_concede() {
    let (mut runner, host, sibling, wrath, umbra) =
        destroy_with_surviving_owner_and_opposing_chooser(
            "Day of Judgment",
            DAY_OF_JUDGMENT,
            CoreType::Sorcery,
        );
    let pending = runner.cast(wrath).commit().try_resolve().unwrap();
    assert!(matches!(
        pending.final_waiting_for(),
        WaitingFor::ReplacementChoice { player: P1, .. }
    ));
    assert!(runner.state().pending_replacement.is_some());
    assert_eq!(runner.state().objects[&host].controller, P1);
    assert_eq!(runner.state().objects[&host].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&sibling].zone, Zone::Battlefield);
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        unreachable!("the required choice was asserted above");
    };
    let armor = candidates
        .iter()
        .position(|candidate| candidate.source_id == umbra)
        .expect("the living controller is offered its host's Hyena Umbra");
    runner
        .act(GameAction::ChooseReplacement { index: armor })
        .expect("the living controller chooses the printed umbra armor replacement");
    assert_eq!(runner.state().objects[&host].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&umbra].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&host]
            .counters(Reader::Outside)
            .get(&CounterType::Shield),
        Some(&1)
    );
    assert_eq!(runner.state().objects[&sibling].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&wrath].zone, Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolution_stack.is_empty());
    runner
        .state()
        .resolution_stack
        .validate_at_rest(&runner.state().waiting_for)
        .expect("the living chooser completes at a valid public boundary");
}

/// CR 800.4a + CR 616.1: the same reconsultation belongs to an ordinary
/// singleton Destroy, not only to the staged-population cursor.
/// CR 702.89a: choosing armor destroys that Aura and leaves the shield intact.
#[test]
fn singleton_destroy_reasks_the_surviving_controller_and_applies_armor() {
    let p2 = PlayerId(2);
    let (mut runner, host, sibling, murder, umbra) =
        destroy_with_surviving_owner_and_opposing_chooser("Murder", MURDER, CoreType::Instant);
    let pending = runner
        .cast(murder)
        .target_object(host)
        .commit()
        .try_resolve()
        .unwrap();
    assert!(matches!(
        pending.final_waiting_for(),
        WaitingFor::ReplacementChoice { player: P1, .. }
    ));
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the singleton event must be reasked: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, p2);
    assert_eq!(candidates.len(), 2);
    let armor = candidates
        .iter()
        .position(|candidate| candidate.source_id == umbra)
        .expect("the surviving controller can choose the printed armor replacement");
    runner
        .act(GameAction::ChooseReplacement { index: armor })
        .unwrap();
    let state = runner.state();
    assert_eq!(state.objects[&host].controller, p2);
    assert_eq!(state.objects[&host].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&host]
            .counters(Reader::Outside)
            .get(&CounterType::Shield),
        Some(&1)
    );
    assert_eq!(state.objects[&umbra].zone, Zone::Graveyard);
    assert_eq!(state.objects[&sibling].zone, Zone::Battlefield);
    assert_eq!(state.objects[&murder].zone, Zone::Graveyard);
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.pending_replacement.is_none());
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    state
        .resolution_stack
        .validate_at_rest(&state.waiting_for)
        .expect("the singleton reconsultation completes at a valid boundary");
}

/// CR 800.4a + CR 616.1 + CR 702.89a: removed sources are not stale candidates.
/// With zero surviving Auras, destroy the host; with one, apply its mandatory
/// armor without inventing a new ordering choice.
#[test]
fn staged_destroy_refreshes_zero_or_one_surviving_umbra_after_chooser_departure() {
    let p2 = PlayerId(2);
    for second_owner in [P1, p2] {
        let mut scenario = GameScenario::new_n_player(3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let host = scenario.add_creature(p2, "Grizzly Bears", 2, 2).id();
        let sibling = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let control = scenario
            .add_enchantment_from_oracle(
                P1,
                "Mind Control",
                "Enchant creature\nYou control enchanted creature.",
            )
            .with_subtypes(vec!["Aura"])
            .id();
        let umbras: Vec<_> = [P1, second_owner].into_iter().map(|owner|
            scenario.add_enchantment_from_oracle(
                owner,
                "Hyena Umbra",
                "Enchant creature\nEnchanted creature gets +1/+1 and has first strike.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)",
            ).with_subtypes(vec!["Aura"]).id()
        ).collect();
        let wrath = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);
        let mut runner = scenario.build();
        // Infrastructure exception: preattach the full-Oracle Auras instead
        // of casting them; the pending consultation is produced by the public cast.
        for aura in [control, umbras[0], umbras[1]] {
            engine::game::effects::attach::attach_to(runner.state_mut(), aura, host);
        }
        engine::game::layers::flush_layers(runner.state_mut());
        assert_eq!(runner.state().objects[&host].controller, P1);
        let pending = runner.cast(wrath).commit().try_resolve().unwrap();
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = pending.final_waiting_for()
        else {
            panic!(
                "two printed Auras must offer ordering: {:?}",
                pending.final_waiting_for()
            );
        };
        assert_eq!(*player, P1);
        assert_eq!(candidates.len(), 2);
        for aura in &umbras {
            assert!(candidates
                .iter()
                .any(|candidate| candidate.source_id == *aura));
        }
        let result = runner.act(GameAction::Concede { player_id: P1 }).unwrap();
        let state = runner.state();
        assert_eq!(state.objects[&host].controller, p2);
        assert!(!state.battlefield.contains(&control));
        assert!(!state.battlefield.contains(&umbras[0]));
        if second_owner == P1 {
            assert!(!state.battlefield.contains(&umbras[1]));
            assert_eq!(state.objects[&host].zone, Zone::Graveyard);
            assert_eq!(
                result
                    .events
                    .iter()
                    .filter(|event| matches!(
                        event,
                        GameEvent::CreatureDestroyed { object_id, .. } if *object_id == host
                    ))
                    .count(),
                1,
                "zero remaining replacements must not silently skip the host"
            );
        } else {
            assert_eq!(state.objects[&host].zone, Zone::Battlefield);
            assert_eq!(
                state.objects[&umbras[1]].zone,
                Zone::Graveyard,
                "the one remaining mandatory armor replacement actually destroys its Aura"
            );
            assert!(!result.events.iter().any(|event| matches!(
                event,
                GameEvent::CreatureDestroyed { object_id, .. } if *object_id == host
            )));
        }
        assert_eq!(state.objects[&sibling].zone, Zone::Graveyard);
        assert_eq!(state.objects[&wrath].zone, Zone::Graveyard);
        assert_eq!(
            result
                .events
                .iter()
                .filter(|event| matches!(
                    event,
                    GameEvent::CreatureDestroyed { object_id, .. } if *object_id == sibling
                ))
                .count(),
            1
        );
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(state.pending_replacement.is_none());
        assert!(state.stack.is_empty());
        assert!(state.resolution_stack.is_empty());
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .expect("removing old candidates still completes the original population");
    }
}

/// CR 616.1 + CR 800.4a: retain an already-approved Destroy's inner zone-change
/// event while its controller changes. The reasked source is a graveyard
/// redirect, not a replay of the outer destruction.
#[test]
fn singleton_destroy_inner_graveyard_choice_reasks_after_controller_departure() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(p2, "Grizzly Bears", 2, 2).id();
    let sibling = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let control = scenario
        .add_enchantment_from_oracle(
            P1,
            "Mind Control",
            "Enchant creature\nYou control enchanted creature.",
        )
        .with_subtypes(vec!["Aura"])
        .id();
    let rest = scenario.add_enchantment_from_oracle(
        P0,
        "Rest in Peace",
        "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.",
    ).id();
    let leyline = scenario.add_enchantment_from_oracle(
        P0,
        "Leyline of the Void",
        "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf a card would be put into an opponent's graveyard from anywhere, exile it instead.",
    ).id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = scenario.build();
    // Infrastructure exception: preattach Mind Control instead of casting it;
    // Murder publicly produces the inner consultation and its replacement context.
    engine::game::effects::attach::attach_to(runner.state_mut(), control, host);
    engine::game::layers::flush_layers(runner.state_mut());
    let pending = runner
        .cast(murder)
        .target_object(host)
        .commit()
        .try_resolve()
        .unwrap();
    assert!(matches!(
        pending.final_waiting_for(),
        WaitingFor::ReplacementChoice { player: P1, .. }
    ));
    assert!(matches!(
        &runner.state().pending_replacement.as_ref().unwrap().proposed,
        ProposedEvent::ZoneChange { object_id, from: Zone::Battlefield, to: Zone::Graveyard, .. }
            if *object_id == host
    ));
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the inner move must retain its live choice: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, p2);
    assert_eq!(candidates.len(), 2);
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_id == rest));
    let redirect = candidates
        .iter()
        .position(|candidate| candidate.source_id == leyline)
        .expect("the surviving Leyline is offered for the same inner graveyard move");
    assert!(matches!(
        &runner.state().pending_replacement.as_ref().unwrap().proposed,
        ProposedEvent::ZoneChange { object_id, from: Zone::Battlefield, to: Zone::Graveyard, .. }
            if *object_id == host
    ));
    let result = runner
        .act(GameAction::ChooseReplacement { index: redirect })
        .unwrap();
    let state = runner.state();
    assert_eq!(state.objects[&host].zone, Zone::Exile);
    assert_eq!(state.objects[&sibling].zone, Zone::Battlefield);
    assert_eq!(state.objects[&murder].zone, Zone::Exile);
    assert_eq!(
        result
            .events
            .iter()
            .filter(|event| matches!(
                event,
                GameEvent::ZoneChanged { object_id, .. } if *object_id == host
            ))
            .count(),
        1,
        "the retained inner event moves its subject exactly once"
    );
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.pending_replacement.is_none());
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    state
        .resolution_stack
        .validate_at_rest(&state.waiting_for)
        .expect("the inner redirect completes the singleton Destroy");
}

/// CR 614.5 + CR 616.1 + CR 800.4a: reconsult the modified counter event,
/// preserving its applied replacement and depth while refreshing source control.
/// The printed effects must produce (1 + 1) * 2 + 1 = 5, not restart at one.
#[test]
fn reconsult_preserves_modified_counter_event_after_controller_departure() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(p2, "Grizzly Bears", 2, 2).id();
    let mind_control = scenario
        .add_enchantment_from_oracle(
            P1,
            "Mind Control",
            "Enchant creature\nYou control enchanted creature.",
        )
        .with_subtypes(vec!["Aura"])
        .id();
    let scales = scenario.add_enchantment_from_oracle(
        p2,
        "Hardened Scales",
        "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.",
    ).id();
    let branching = scenario.add_enchantment_from_oracle(
        p2,
        "Branching Evolution",
        "If one or more +1/+1 counters would be put on a creature you control, twice that many +1/+1 counters are put on that creature instead.",
    ).id();
    let steal_scales = scenario
        .add_enchantment_from_oracle(
            P1,
            "Steal Enchantment",
            "Enchant enchantment\nYou control enchanted enchantment.",
        )
        .with_subtypes(vec!["Aura"])
        .id();
    let steal_branching = scenario
        .add_enchantment_from_oracle(
            P1,
            "Steal Enchantment",
            "Enchant enchantment\nYou control enchanted enchantment.",
        )
        .with_subtypes(vec!["Aura"])
        .id();
    let constrictors: Vec<_> = [P1, p2].into_iter().map(|owner|
        scenario.add_creature_from_oracle(
            owner,
            "Winding Constrictor",
            2,
            3,
            "If one or more counters would be put on an artifact or creature you control, that many plus one of each of those kinds of counters are put on that permanent instead.\nIf you would get one or more counters, you get that many plus one of each of those kinds of counters instead.",
        ).with_subtypes(vec!["Snake"]).id()
    ).collect();
    let travel = scenario.add_spell_to_hand_from_oracle(
        P0,
        "Travel Preparations",
        false,
        "Put a +1/+1 counter on each of up to two target creatures.\nFlashback {1}{W} (You may cast this card from your graveyard for its flashback cost. Then exile it.)",
    ).with_mana_cost(ManaCost::zero()).id();
    let mut runner = scenario.build();
    // Infrastructure exception: preattach the full-Oracle control Auras instead
    // of casting them. Travel Preparations publicly creates every pending event.
    for (aura, enchanted) in [
        (mind_control, host),
        (steal_scales, scales),
        (steal_branching, branching),
    ] {
        engine::game::effects::attach::attach_to(runner.state_mut(), aura, enchanted);
    }
    engine::game::layers::flush_layers(runner.state_mut());
    for id in [host, scales, branching] {
        assert_eq!(runner.state().objects[&id].controller, P1);
    }
    let pending = runner
        .cast(travel)
        .target_object(host)
        .commit()
        .try_resolve()
        .unwrap();
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = pending.final_waiting_for()
    else {
        panic!(
            "the printed counter replacements must offer ordering: {:?}",
            pending.final_waiting_for()
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(candidates.len(), 3);
    for source in [scales, branching, constrictors[0]] {
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == source));
    }
    let scales_index = candidates
        .iter()
        .position(|candidate| candidate.source_id == scales)
        .expect("select Hardened Scales by its actual source identity");
    runner
        .act(GameAction::ChooseReplacement {
            index: scales_index,
        })
        .unwrap();
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!("Branching and the first controller's Constrictor must still compete");
    };
    assert_eq!(*player, P1);
    assert_eq!(candidates.len(), 2);
    for source in [branching, constrictors[0]] {
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == source));
    }
    let modified = runner
        .state()
        .pending_replacement
        .as_ref()
        .expect("the modified counter event is still suspended");
    assert_eq!(modified.proposed.affected_object_id(), Some(host));
    assert!(matches!(
        &modified.proposed,
        ProposedEvent::AddCounter { count: 2, .. }
    ));
    assert!(modified.depth > 0);
    assert!(modified.proposed.applied_set().iter().any(|key| matches!(
        key, AppliedReplacementKey::Object { source, .. } if *source == scales
    )));
    let retained_proposal = modified.proposed.clone();
    let retained_depth = modified.depth;
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    let wire = serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the modified reasked event serializes");
    let restored = serde_json::from_value::<PersistedGameState>(wire)
        .expect("the modified reasked event decodes")
        .prepare_for_restore(PersistedRestoreFinalization::Immediate)
        .expect("the modified reasked event prepares")
        .finalize_immediately()
        .expect("the modified reasked event finalizes");
    for mut runner in [runner, GameRunner::from_state(restored)] {
        let state = runner.state();
        for id in [host, scales, branching] {
            assert_eq!(state.objects[&id].controller, p2);
        }
        assert!(!state.battlefield.contains(&constrictors[0]));
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = &state.waiting_for
        else {
            panic!("the new controller must choose for the modified counter event");
        };
        assert_eq!(*player, p2);
        assert_eq!(candidates.len(), 2);
        for source in [branching, constrictors[1]] {
            assert!(candidates
                .iter()
                .any(|candidate| candidate.source_id == source));
        }
        assert!(
            !candidates
                .iter()
                .any(|candidate| candidate.source_id == scales),
            "the already-applied Scales must not be offered again after control reversion"
        );
        let modified = state.pending_replacement.as_ref().unwrap();
        assert_eq!(modified.proposed, retained_proposal);
        assert_eq!(modified.depth, retained_depth);
        let branching_index = candidates
            .iter()
            .position(|candidate| candidate.source_id == branching)
            .expect(
                "double the retained two counters before adding the surviving Constrictor's one",
            );
        runner
            .act(GameAction::ChooseReplacement {
                index: branching_index,
            })
            .unwrap();
        let state = runner.state();
        assert_eq!(state.objects[&host].counters(Reader::Outside).get(&CounterType::Plus1Plus1), Some(&5),
            "preserve Scales' earlier +1, then apply Branching and the current controller's Constrictor");
        assert_eq!(state.objects[&travel].zone, Zone::Graveyard);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(state.pending_replacement.is_none());
        assert!(state.stack.is_empty());
        assert!(state.resolution_stack.is_empty());
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .expect("the modified counter event finishes after its source-identified answer");
    }
}

/// CR 800.4a + CR 616.1: each departure consults the event's current authority,
/// not the chooser captured at its first pause.
#[test]
fn staged_destroy_can_reask_after_two_successive_controller_departures() {
    let p2 = PlayerId(2);
    let p3 = PlayerId(3);
    let mut scenario = GameScenario::new_n_player(4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(p3, "Grizzly Bears", 2, 2).id();
    scenario.with_counter(host, CounterType::Shield, 1);
    let sibling = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let earlier_control = scenario
        .add_enchantment_from_oracle(
            p2,
            "Mind Control",
            "Enchant creature\nYou control enchanted creature.",
        )
        .with_subtypes(vec!["Aura"])
        .id();
    let later_control = scenario
        .add_enchantment_from_oracle(
            P1,
            "Mind Control",
            "Enchant creature\nYou control enchanted creature.",
        )
        .with_subtypes(vec!["Aura"])
        .id();
    let umbra = scenario.add_enchantment_from_oracle(
        p3,
        "Hyena Umbra",
        "Enchant creature\nEnchanted creature gets +1/+1 and has first strike.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)",
    ).with_subtypes(vec!["Aura"]).id();
    let day = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);
    let mut runner = scenario.build();
    // Infrastructure exception: preattach both printed control Auras in
    // timestamp order and the Umbra, then publicly produce the Destroy event.
    for aura in [earlier_control, later_control, umbra] {
        engine::game::effects::attach::attach_to(runner.state_mut(), aura, host);
    }
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&host].controller, P1);
    let pending = runner.cast(day).commit().try_resolve().unwrap();
    assert!(matches!(
        pending.final_waiting_for(),
        WaitingFor::ReplacementChoice { player: P1, .. }
    ));
    let original = runner
        .state()
        .pending_replacement
        .as_ref()
        .unwrap()
        .proposed
        .clone();
    let original_depth = runner.state().pending_replacement.as_ref().unwrap().depth;
    for (leaver, next_controller) in [(P1, p2), (p2, p3)] {
        runner
            .act(GameAction::Concede { player_id: leaver })
            .unwrap();
        assert_eq!(runner.state().objects[&host].controller, next_controller);
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = &runner.state().waiting_for
        else {
            panic!("each surviving controller must receive the unanswered consultation");
        };
        assert_eq!(*player, next_controller);
        assert_eq!(candidates.len(), 2);
        for source in [host, umbra] {
            assert!(candidates
                .iter()
                .any(|candidate| candidate.source_id == source));
        }
        let pending = runner.state().pending_replacement.as_ref().unwrap();
        assert_eq!(pending.proposed, original);
        assert_eq!(pending.depth, original_depth);
        assert_eq!(runner.state().objects[&sibling].zone, Zone::Battlefield);
    }
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        unreachable!("the second reasked prompt was asserted above");
    };
    let shield = candidates
        .iter()
        .position(|candidate| candidate.source_id == host)
        .expect("P3 can choose its host's shield after both control Auras leave");
    runner
        .act(GameAction::ChooseReplacement { index: shield })
        .unwrap();
    let state = runner.state();
    assert_eq!(state.objects[&host].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&host]
            .counters(Reader::Outside)
            .get(&CounterType::Shield)
            .copied()
            .unwrap_or(0),
        0
    );
    assert_eq!(state.objects[&umbra].zone, Zone::Battlefield);
    assert_eq!(state.objects[&sibling].zone, Zone::Graveyard);
    assert_eq!(state.objects[&day].zone, Zone::Graveyard);
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.pending_replacement.is_none());
    assert!(state.stack.is_empty());
    assert!(state.resolution_stack.is_empty());
    state
        .resolution_stack
        .validate_at_rest(&state.waiting_for)
        .expect("the twice-reasked population finishes without an orphaned owner");
}

/// CR 104.1 + CR 104.2a: a two-player concession ends the game immediately;
/// replacement reconciliation must not publish a new living-player choice.
#[test]
fn two_player_replacement_chooser_concession_keeps_game_over() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.with_counter(host, CounterType::Shield, 1);
    let umbra = scenario.add_enchantment_from_oracle(
        P1,
        "Hyena Umbra",
        "Enchant creature\nEnchanted creature gets +1/+1 and has first strike.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)",
    ).with_subtypes(vec!["Aura"]).id();
    let day = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);
    let mut runner = scenario.build();
    // Infrastructure exception: preattach the printed protection Aura instead
    // of casting it; Day publicly produces the genuine two-candidate prompt.
    engine::game::effects::attach::attach_to(runner.state_mut(), umbra, host);
    let pending = runner.cast(day).commit().try_resolve().unwrap();
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = pending.final_waiting_for()
    else {
        panic!("the game must first reach its real replacement choice");
    };
    assert_eq!(*player, P1);
    assert_eq!(candidates.len(), 2);
    for source in [host, umbra] {
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == source));
    }
    runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    let state = runner.state();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::GameOver { winner: Some(P0) }
    ));
    assert!(state.pending_replacement.is_none());
    assert!(state.resolution_stack.is_empty());
}

/// CR 400.7: the later member returns to the battlefield as a NEW
/// object, with a live replacement ready to ask for that new object. It is still
/// never offered: the staged population froze the old incarnation, so the guard
/// preempts the slot instead of consulting the replacement.
///
/// Since the live scheduler (CR 616.1 + CR 101.4) every member is consulted in
/// the sweep before any prompt: the later bear had no replacement then, so it
/// is already approved for its OLD incarnation when the first choice is asked.
/// The property is unchanged: the new object is never offered the replacement,
/// and the approved slot is retired at delivery as gone, leaving the returned
/// object untouched.
#[test]
fn later_member_returned_as_a_new_incarnation_is_never_offered() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let watcher = scenario.add_creature(P0, "Watcher of P0", 1, 1).id();
    let first = scenario.add_creature(P1, "First Bear", 2, 2).id();
    let later = scenario.add_creature(P1, "Later Bear", 2, 2).id();
    let day = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);

    let mut runner = scenario.build();
    add_source_authority_optional_replacement(runner.state_mut(), watcher, "First Bear");
    runner.cast(day).commit();
    resolve_to_first_replacement_choice(&mut runner);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    let staged = runner
        .state()
        .active_batch_delivery()
        .and_then(|pending| pending.staged.as_ref())
        .expect("the staged owner is parked at the choice");
    assert!(
        staged.members.iter().any(|member| {
            member.identity.object_id == later
                && member.state == engine::types::game_state::StagedBatchMemberState::Approved
        }),
        "premise: the sweep approved the later member's old incarnation before the pause"
    );

    // The later member leaves and returns as a new incarnation, carrying a live
    // replacement that WOULD prompt if it were consulted as itself.
    let mut moved = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), later, Zone::Hand, &mut moved);
    engine::game::zones::move_to_zone(runner.state_mut(), later, Zone::Battlefield, &mut moved);
    add_source_authority_optional_replacement(runner.state_mut(), watcher, "Later Bear");

    runner
        .act(GameAction::ChooseReplacement { index: 1 })
        .expect("P0 declines the first member's replacement");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { .. }
        ),
        "the new incarnation is never offered: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(
        zone_of_state(runner.state(), later),
        Zone::Battlefield,
        "the returned object is untouched by the frozen population"
    );
    assert_eq!(zone_of_state(runner.state(), first), Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// The staged member for `object` at the current pause.
fn staged_member_of(
    runner: &GameRunner,
    object: ObjectId,
) -> engine::types::game_state::StagedBatchMember {
    runner
        .state()
        .active_batch_delivery()
        .and_then(|pending| pending.staged.as_ref())
        .expect("the staged owner is parked at the choice")
        .members
        .iter()
        .find(|member| member.identity.object_id == object)
        .cloned()
        .expect("the object is a staged member")
}

/// Infrastructure exception: preattach the full-Oracle Auras instead of casting
/// them; the destruction population is produced by the public cast.
fn two_umbras_on(scenario: &mut GameScenario, owner: PlayerId) -> [ObjectId; 2] {
    [("Hyena Umbra", HYENA_UMBRA), ("Spider Umbra", SPIDER_UMBRA)].map(|(name, oracle)| {
        scenario
            .add_enchantment_from_oracle(owner, name, oracle)
            .with_subtypes(vec!["Aura"])
            .id()
    })
}

/// CR 400.7 + CR 616.1: a member approved while another member's decision is
/// outstanding is delivered only if it is still the same object when the
/// population is delivered.
///
/// Akroma's Vengeance says "Destroy all artifacts, creatures, and
/// enchantments." P1's Grizzly Bears wears Hyena Umbra and Spider Umbra, so P1
/// chooses which armor applies (CR 616.1). Both Auras are members in their own
/// right and are approved for destruction while that choice is open.
///
/// Synthetic step, as in the test above: while P1 is deciding, Spider Umbra is
/// moved out and back by direct zone moves (no printed effect acts during a
/// replacement choice), is attached again, and is regenerated by the effect's
/// own resolver (CR 701.19a; the nearest printed source of such a shield is
/// Welding Jar, "Sacrifice this artifact: Regenerate target artifact."). The
/// destruction approved for the old object neither moves the new one nor
/// spends its shield.
#[test]
fn approved_member_returned_as_a_new_incarnation_is_not_delivered() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let host = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let [hyena, spider] = two_umbras_on(&mut scenario, P1);
    let vengeance = zero_cost_spell(&mut scenario, "Akroma's Vengeance", AKROMAS_VENGEANCE);

    let mut runner = scenario.build();
    for aura in [hyena, spider] {
        engine::game::effects::attach::attach_to(runner.state_mut(), aura, host);
    }
    engine::game::layers::flush_layers(runner.state_mut());
    runner.cast(vengeance).commit();
    resolve_to_first_replacement_choice(&mut runner);
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected P1's Umbra choice");
    };
    assert_eq!(player, P1);
    assert_eq!(
        staged_member_of(&runner, spider).state,
        engine::types::game_state::StagedBatchMemberState::Approved,
        "premise: Spider Umbra's own destruction is approved"
    );

    let mut moved = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), spider, Zone::Hand, &mut moved);
    engine::game::zones::move_to_zone(runner.state_mut(), spider, Zone::Battlefield, &mut moved);
    engine::game::effects::attach::attach_to(runner.state_mut(), spider, host);
    // The shield a resolving "Regenerate" creates for the new object.
    engine::game::effects::regenerate::resolve(
        runner.state_mut(),
        &ResolvedAbility::new(
            Effect::Regenerate {
                target: TargetFilter::SelfRef,
                scope: engine::types::ability::EffectScope::Single,
            },
            vec![],
            spider,
            P1,
        ),
        &mut moved,
    )
    .expect("the regeneration shield is created");

    let hyena_index = candidates
        .iter()
        .position(|candidate| candidate.source_id == hyena)
        .expect("Hyena Umbra is offered");
    runner
        .act(GameAction::ChooseReplacement { index: hyena_index })
        .expect("P1 applies Hyena Umbra");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the batch completes: {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().resolution_stack.is_empty());
    let returned = &runner.state().objects[&spider];
    assert_eq!(
        returned.zone,
        Zone::Battlefield,
        "the returned object is untouched by the frozen population"
    );
    assert!(
        !returned.tapped,
        "CR 701.19a: the new object was not regenerated"
    );
    assert_eq!(
        returned
            .replacement_definitions
            .iter_all()
            .filter(|replacement| {
                replacement.shield_kind == engine::types::ability::ShieldKind::Regeneration
                    && !replacement.is_consumed
            })
            .count(),
        1,
        "the new object's regeneration shield is unspent"
    );
    assert_eq!(zone_of_state(runner.state(), host), Zone::Battlefield);
    assert_eq!(zone_of_state(runner.state(), hyena), Zone::Graveyard);
}

/// CR 400.7 + CR 616.1: a held decision whose own object has become a new
/// object is dropped unasked.
///
/// Akroma's Vengeance says "Destroy all artifacts, creatures, and
/// enchantments." P0's Grizzly Bears and P1's Runeclaw Bear each wear Hyena
/// Umbra and Spider Umbra. The active player P0 is asked first (CR 101.4); P1's
/// armor decision is held, and P1's two Auras are approved in their own right.
///
/// Synthetic step, as in the tests above: while P0 is deciding, P1's bear is
/// moved out and back by direct zone moves and its Auras are attached again.
/// The frozen population holds the old bear, so P1 is never asked, the returned
/// bear stays, and both of P1's Auras are destroyed as the enchantments they
/// are.
#[test]
fn held_member_returned_as_a_new_incarnation_is_never_asked() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let p0_host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let p0_auras = two_umbras_on(&mut scenario, P0);
    let p1_host = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let p1_auras = two_umbras_on(&mut scenario, P1);
    let vengeance = zero_cost_spell(&mut scenario, "Akroma's Vengeance", AKROMAS_VENGEANCE);

    let mut runner = scenario.build();
    for (host, auras) in [(p0_host, p0_auras), (p1_host, p1_auras)] {
        for aura in auras {
            engine::game::effects::attach::attach_to(runner.state_mut(), aura, host);
        }
    }
    engine::game::layers::flush_layers(runner.state_mut());
    runner.cast(vengeance).commit();
    resolve_to_first_replacement_choice(&mut runner);
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!("expected P0's Umbra choice");
    };
    assert_eq!(player, P0, "CR 101.4: the active player is asked first");
    assert!(
        staged_member_of(&runner, p1_host).held_decision.is_some(),
        "premise: P1's decision is held"
    );
    for aura in p1_auras {
        assert_eq!(
            staged_member_of(&runner, aura).state,
            engine::types::game_state::StagedBatchMemberState::Approved,
            "premise: P1's Auras are approved in their own right"
        );
    }

    let mut moved = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), p1_host, Zone::Hand, &mut moved);
    engine::game::zones::move_to_zone(runner.state_mut(), p1_host, Zone::Battlefield, &mut moved);
    for aura in p1_auras {
        engine::game::effects::attach::attach_to(runner.state_mut(), aura, p1_host);
    }

    let hyena_index = candidates
        .iter()
        .position(|candidate| candidate.source_id == p0_auras[0])
        .expect("P0's Hyena Umbra is offered");
    let answered = runner
        .act(GameAction::ChooseReplacement { index: hyena_index })
        .expect("P0 applies Hyena Umbra");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "P1 is never asked about the old bear: {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().resolution_stack.is_empty());
    assert_eq!(
        zone_of_state(runner.state(), p1_host),
        Zone::Battlefield,
        "the returned bear is untouched by the frozen population"
    );
    for aura in p1_auras {
        assert_eq!(
            zone_of_state(runner.state(), aura),
            Zone::Graveyard,
            "P1's Aura is destroyed as a member in its own right"
        );
        assert_eq!(destroyed_reports_of(&answered.events, aura), 1);
    }
    assert_eq!(zone_of_state(runner.state(), p0_host), Zone::Battlefield);
    assert_eq!(zone_of_state(runner.state(), p0_auras[0]), Zone::Graveyard);
    assert_eq!(
        zone_of_state(runner.state(), p0_auras[1]),
        Zone::Graveyard,
        "the unchosen Aura is destroyed directly"
    );
}

const HYENA_UMBRA: &str = "Enchant creature\nEnchanted creature gets +1/+1 and has first strike.\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)";

/// CR 616.1 + CR 800.4a + CR 701.8a: a Destroy member whose outer consultation
/// paused and was then approved (its chooser left with both Umbras, so nothing
/// replaces the destruction) is still the asking member: its inner
/// Battlefield-to-Graveyard consultation runs before the next member is asked.
/// (Before the live scheduler the asking member was the one at the approval
/// cursor; it is now named by identity in `StagedBatchDelivery::asking`, and
/// the sweep has already consulted the second member, which holds P2's
/// decision until P1's is settled.)
/// Day of Judgment says "Destroy all creatures." The first host is P2's creature
/// under P1's Mind Control wearing two of P1's Hyena Umbras (P1 orders them);
/// the second is P2's creature wearing two of P2's own Hyena Umbras (P2 orders
/// them). The batch is saved and reopened at both prompts, so a second member
/// parked while the first is still mid-consultation fails the staged validator.
#[test]
fn approved_outer_destroy_finishes_before_the_next_member_parks() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let first = scenario.add_creature(p2, "Grizzly Bears", 2, 2).id();
    let second = scenario.add_creature(p2, "Runeclaw Bear", 2, 2).id();
    let control = scenario
        .add_enchantment_from_oracle(
            P1,
            "Mind Control",
            "Enchant creature\nYou control enchanted creature.",
        )
        .with_subtypes(vec!["Aura"])
        .id();
    let umbras: Vec<ObjectId> = [P1, P1, p2, p2]
        .into_iter()
        .map(|owner| {
            scenario
                .add_enchantment_from_oracle(owner, "Hyena Umbra", HYENA_UMBRA)
                .with_subtypes(vec!["Aura"])
                .id()
        })
        .collect();
    let day = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);
    let mut runner = scenario.build();
    // Infrastructure exception: preattach the full-Oracle Auras instead of
    // casting them; the consultations are produced by the public cast.
    for (aura, host) in [
        (control, first),
        (umbras[0], first),
        (umbras[1], first),
        (umbras[2], second),
        (umbras[3], second),
    ] {
        engine::game::effects::attach::attach_to(runner.state_mut(), aura, host);
    }
    engine::game::layers::flush_layers(runner.state_mut());
    assert_eq!(runner.state().objects[&first].controller, P1);

    runner.cast(day).commit();
    resolve_to_first_replacement_choice(&mut runner);
    match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice {
            player, candidates, ..
        } => {
            assert_eq!(
                *player, P1,
                "the first member's controller orders its Umbras"
            );
            assert_eq!(candidates.len(), 2);
            assert!(candidates
                .iter()
                .all(|candidate| candidate.source_id == umbras[0]
                    || candidate.source_id == umbras[1]));
        }
        other => panic!("expected P1's Umbra order for the first member, got {other:?}"),
    }
    round_trip_staged(&mut runner);

    // P1 leaves: Mind Control and both of P1's Umbras leave with it, so the
    // first member's destruction is approved with nothing left to replace it.
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("P1 concedes at its own prompt");
    match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice {
            player, candidates, ..
        } => {
            assert_eq!(
                *player, p2,
                "the second member's controller orders its Umbras"
            );
            assert_eq!(candidates.len(), 2);
            assert!(candidates
                .iter()
                .all(|candidate| candidate.source_id == umbras[2]
                    || candidate.source_id == umbras[3]));
        }
        other => panic!("expected P2's Umbra order for the second member, got {other:?}"),
    }
    let staged = runner
        .state()
        .active_batch_delivery()
        .and_then(|pending| pending.staged.as_ref())
        .expect("the staged owner is parked at the second prompt");
    // CR 616.1 + CR 101.4: the member being asked is the staged `asking`
    // identity; the sweep cursor is already past both members.
    assert_eq!(
        staged.asking.map(|asking| asking.object_id),
        Some(second),
        "the parked member is the asking member"
    );
    assert_eq!(
        staged.cursor,
        staged.members.len(),
        "the sweep consulted every member"
    );
    let first_member = staged
        .members
        .iter()
        .find(|member| member.identity.object_id == first)
        .expect("the first member is in the cohort");
    assert!(
        first_member.held_decision.is_none()
            && matches!(
                first_member.state,
                engine::types::game_state::StagedBatchMemberState::Approved
            ),
        "the approved first member finished its inner consultation before P2 is asked, got {:?}",
        first_member.state
    );
    round_trip_staged(&mut runner);

    let chosen = match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice { candidates, .. } => candidates
            .iter()
            .position(|candidate| candidate.source_id == umbras[2])
            .expect("P2's first Umbra is offered"),
        other => panic!("expected the reopened second prompt, got {other:?}"),
    };
    let answered = runner
        .act(GameAction::ChooseReplacement { index: chosen })
        .expect("P2 applies its first Umbra");
    let state = runner.state();
    assert_eq!(state.objects[&first].zone, Zone::Graveyard);
    assert_eq!(state.objects[&second].zone, Zone::Battlefield);
    assert_eq!(state.objects[&umbras[2]].zone, Zone::Graveyard);
    assert_eq!(state.objects[&umbras[3]].zone, Zone::Battlefield);
    assert_eq!(
        answered
            .events
            .iter()
            .filter(|event| matches!(
                event,
                GameEvent::CreatureDestroyed { object_id, .. } if *object_id == first
            ))
            .count(),
        1,
        "the approved first member is destroyed exactly once"
    );
    assert!(!answered.events.iter().any(|event| matches!(
        event,
        GameEvent::CreatureDestroyed { object_id, .. } if *object_id == second
    )));
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(state.pending_replacement.is_none());
    assert!(state.resolution_stack.is_empty());
}

/// CR 400.7: a staged member that changed zone while an earlier
/// chooser was answering is refused before any replacement is offered for it.
/// The pause here is a real replacement choice, not the commander graveyard SBA
/// that runs after delivery.
///
/// Since the live scheduler (CR 616.1 + CR 101.4) every member is consulted in
/// the sweep before any prompt: the later bear needs no choice, so it is
/// already approved (not unconsulted) when the first member's choice is asked.
/// The property is unchanged: once it has left, it is retired at delivery as
/// gone, never destroyed from its new zone, and no delivery is attempted.
#[test]
fn staged_member_that_left_during_a_pause_is_not_consulted() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let watcher = scenario.add_creature(P0, "Watcher of P0", 1, 1).id();
    let first = scenario.add_creature(P1, "First Bear", 2, 2).id();
    let later = scenario.add_creature(P1, "Later Bear", 2, 2).id();
    let day = zero_cost_spell(&mut scenario, "Day of Judgment", DAY_OF_JUDGMENT);

    let mut runner = scenario.build();
    add_source_authority_optional_replacement(runner.state_mut(), watcher, "First Bear");
    runner.cast(day).commit();
    resolve_to_first_replacement_choice(&mut runner);
    match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice {
            player, candidates, ..
        } => {
            assert_eq!(*player, P0, "the first member's chooser is asked first");
            assert!(candidates
                .iter()
                .any(|candidate| candidate.source_id == watcher));
        }
        other => panic!("expected the first member's replacement choice, got {other:?}"),
    }
    let staged = runner
        .state()
        .active_batch_delivery()
        .and_then(|pending| pending.staged.as_ref())
        .expect("the staged owner is parked at the choice");
    assert!(
        staged.members.iter().any(|member| {
            member.identity.object_id == later
                && member.state == engine::types::game_state::StagedBatchMemberState::Approved
                && member.held_decision.is_none()
        }),
        "the sweep approved the later member, which needs no choice, before the pause"
    );

    // Stand-in for another effect moving the not-yet-consulted member while the
    // chooser is still deciding.
    let mut moved = Vec::new();
    engine::game::zones::move_to_zone(runner.state_mut(), later, Zone::Hand, &mut moved);
    assert_eq!(zone_of_state(runner.state(), later), Zone::Hand);

    let answered = runner
        .act(GameAction::ChooseReplacement { index: 1 })
        .expect("P0 declines, so the first member is destroyed");
    assert_eq!(zone_of_state(runner.state(), first), Zone::Graveyard);
    assert_eq!(
        zone_of_state(runner.state(), later),
        Zone::Hand,
        "the departed member is never destroyed from its new zone"
    );
    assert!(
        !answered.events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, .. } if *object_id == later
        )),
        "no delivery is attempted for the member that left"
    );
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

/// Test fixture only: no printed card has this exact shape (an optional
/// `Moved` replacement whose chooser is the granting source's controller).
/// Nearest printed analogue: Battletide Alchemist ("If a source an opponent
/// controls would deal damage to a player, you may prevent that damage"),
/// where the choice authority is the replacement source's controller under
/// CR 616.1. Used here to park a real replacement choice, not to test ordering.
fn source_authority_optional_replacement(card: &str) -> ReplacementDefinition {
    // Infrastructure: no printed card has this optional source-controller redirect.
    // Rest in Peace is the nearest mandatory graveyard redirect.
    ReplacementDefinition::new(ReplacementEvent::Moved)
        .mode(ReplacementMode::Optional { decline: None })
        .valid_card(TargetFilter::Typed(engine::types::ability::TypedFilter {
            type_filters: vec![engine::types::ability::TypeFilter::Creature],
            controller: None,
            properties: vec![engine::types::ability::FilterProp::Named {
                name: card.to_string(),
            }],
        }))
        .choice_authority(engine::types::ability::ReplacementChoiceAuthority::SourceController)
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: engine::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Exile,
                target: TargetFilter::Any,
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
        ))
}

fn add_source_authority_optional_replacement(state: &mut GameState, watcher: ObjectId, card: &str) {
    state
        .objects
        .get_mut(&watcher)
        .expect("watcher exists")
        .replacement_definitions
        .push(source_authority_optional_replacement(card));
}

/// Serialize, decode through the checked restore boundary, and reopen.
fn round_trip_staged(runner: &mut GameRunner) {
    runner
        .state()
        .resolution_stack
        .validate_at_rest(&runner.state().waiting_for)
        .expect("the pause validates before the save");
    let saved = serde_json::to_string(&PersistedGameState::capture(runner.state().clone()))
        .expect("the pause serializes");
    let restored = serde_json::from_str::<PersistedGameState>(&saved)
        .expect("the pause restores")
        .into_game_state()
        .expect("the pause finalizes");
    restored
        .resolution_stack
        .validate_at_rest(&restored.waiting_for)
        .expect("the restored pause validates");
    *runner.state_mut() = restored;
}

fn zone_of_state(state: &GameState, id: ObjectId) -> Zone {
    state.objects[&id].zone
}

/// Pass priority until the spell resolves into its first replacement choice.
fn resolve_to_first_replacement_choice(runner: &mut GameRunner) {
    for _ in 0..16 {
        match &runner.state().waiting_for {
            WaitingFor::ReplacementChoice { .. } | WaitingFor::CommanderZoneChoice { .. } => return,
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes to resolve the spell");
            }
            other => panic!("expected a replacement choice, got {other:?}"),
        }
    }
    panic!("the destruction never reached a replacement choice");
}

const AKROMAS_VENGEANCE: &str =
    "Destroy all artifacts, creatures, and enchantments.\nCycling {3} ({3}, Discard this card: Draw a card.)";

const SPIDER_UMBRA: &str = "Enchant creature\nEnchanted creature gets +1/+1 and has reach. (It can block creatures with flying.)\nUmbra armor (If enchanted creature would be destroyed, instead remove all damage from it and destroy this Aura.)";

fn zone_changes_of(events: &[GameEvent], id: ObjectId) -> Vec<&GameEvent> {
    events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::ZoneChanged { object_id, .. } if *object_id == id),
        )
        .collect()
}

fn destroyed_reports_of(events: &[GameEvent], id: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(event, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == id)
        })
        .count()
}

/// CR 702.89a + CR 400.6: both legal orders destroy the Aura once and
/// Bane of Progress counts that same destruction once.
#[test]
fn bane_armor_counts_once_in_both_legal_orders() {
    let db =
        engine::database::card_db::CardDatabase::from_integration_fixture_typing_faces_on_read()
            .unwrap();
    for aura_first in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let bears = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let runeclaw = s.add_creature(P0, "Runeclaw Bear", 2, 2).id();
        let thopter = s.add_real_card(P0, "Ornithopter", Zone::Hand, &db);
        // CR 303.4a: the exported face carries the parameterized Enchant
        // keyword that supplies the Aura spell's target.
        let aura = s.add_real_card(P0, "Hyena Umbra", Zone::Hand, &db);
        s.with_mana_pool(
            P0,
            vec![engine::types::mana::ManaUnit::new(
                engine::types::mana::ManaType::White,
                ObjectId(0),
                false,
                vec![],
            )],
        );
        let graft = zero_cost_spell(&mut s, "Aura Graft", "Gain control of target Aura that's attached to a permanent. Attach it to another permanent it can enchant.");
        // Full printed trigger; the existing typed definition isolates runtime support.
        let bane = s
            .add_creature_to_hand(P0, "Bane of Progress", 2, 2)
            .with_trigger_definition(bane_etb())
            .id();
        let mut runner = s.build();
        if aura_first {
            runner.cast(aura).target_object(bears).resolve();
            runner.cast(thopter).resolve();
            runner.cast(graft).target_object(aura).resolve();
            let WaitingFor::EffectZoneChoice {
                effect_kind: EffectKind::Attach,
                cards,
                ..
            } = &runner.state().waiting_for
            else {
                panic!("Aura Graft must offer another host");
            };
            assert!(cards.contains(&thopter) && cards.contains(&runeclaw));
            assert!(!cards.contains(&bears));
            runner
                .act(GameAction::SelectCards {
                    cards: vec![thopter],
                })
                .unwrap();
            runner.advance_until_stack_empty();
        } else {
            runner.cast(thopter).resolve();
            runner.cast(aura).target_object(thopter).resolve();
        }
        assert_eq!(
            runner.state().objects[&aura].attached_to,
            Some(engine::game::game_object::AttachTarget::Object(thopter))
        );
        let events = runner.cast(bane).commit().events().to_vec();
        let events = resolve_prompts_and_triggers(&mut runner, events);
        assert_eq!(runner.state().objects[&thopter].zone, Zone::Battlefield);
        assert_eq!(runner.state().objects[&aura].zone, Zone::Graveyard);
        assert_eq!(zone_changes_of(&events, aura).len(), 1);
        assert_eq!(destroyed_reports_of(&events, aura), 1);
        assert_eq!(destroyed_reports_of(&events, thopter), 0);
        assert!(events.iter().any(|event| matches!(event, GameEvent::CreatureDestroyed { object_id, source_id: Some(source), .. } if *object_id == aura && *source == bane)));
        assert_eq!(
            runner.state().objects[&bane]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1),
            Some(&1)
        );
    }
}

/// CR 702.89a + CR 701.8a + CR 603.10a: Akroma's Vengeance destroys the
/// creature and its Hyena Umbra at once. The Umbra's armor replaces the
/// creature's destruction by destroying the Aura, so the Aura's own slot has
/// exactly one occurrence (it is put into the graveyard once) whether the Aura
/// is consulted before or after the creature it protects. A later host's armor
/// choice must keep every approved departure on the battlefield until all
/// simultaneous replacement decisions are complete (CR 400.6).
#[test]
fn akromas_vengeance_umbra_member_gets_one_terminal_in_either_order() {
    for (aura_first, later_choice) in [(true, false), (false, false), (true, true), (false, true)] {
        let case = format!("aura_first={aura_first} later_choice={later_choice}");
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let add_aura = |scenario: &mut GameScenario, name: &str, oracle: &str| {
            scenario
                .add_enchantment_from_oracle(P1, name, oracle)
                .with_subtypes(vec!["Aura"])
                .id()
        };
        let (umbra, host) = if aura_first {
            let umbra = add_aura(&mut scenario, "Hyena Umbra", HYENA_UMBRA);
            (umbra, scenario.add_creature(P1, "Grizzly Bears", 2, 2).id())
        } else {
            let host = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
            (add_aura(&mut scenario, "Hyena Umbra", HYENA_UMBRA), host)
        };
        let bystander = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
        let later = later_choice.then(|| {
            let hyena = add_aura(&mut scenario, "Hyena Umbra", HYENA_UMBRA);
            let spider = add_aura(&mut scenario, "Spider Umbra", SPIDER_UMBRA);
            let host = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
            (hyena, spider, host)
        });
        let vengeance = zero_cost_spell(&mut scenario, "Akroma's Vengeance", AKROMAS_VENGEANCE);
        let mut runner = scenario.build();
        // Infrastructure exception: preattach the full-Oracle Auras instead of
        // casting them; the destruction population is produced by the public cast.
        engine::game::effects::attach::attach_to(runner.state_mut(), umbra, host);
        if let Some((hyena, spider, later_host)) = later {
            engine::game::effects::attach::attach_to(runner.state_mut(), hyena, later_host);
            engine::game::effects::attach::attach_to(runner.state_mut(), spider, later_host);
        }
        engine::game::layers::flush_layers(runner.state_mut());
        let umbra_identity = ObjectIncarnationRef::from_object(&runner.state().objects[&umbra]);

        let mut events = Vec::new();
        if let Some((hyena, spider, later_host)) = later {
            events.extend(runner.cast(vengeance).commit().events().to_vec());
            for _ in 0..8 {
                if matches!(
                    runner.state().waiting_for,
                    WaitingFor::ReplacementChoice { .. }
                ) {
                    break;
                }
                events.extend(runner.act(GameAction::PassPriority).unwrap().events);
            }
            let WaitingFor::ReplacementChoice {
                player,
                candidates,
                kind: ReplacementChoiceKind::Order,
                ..
            } = runner.state().waiting_for.clone()
            else {
                panic!(
                    "{case}: expected the later host's Umbra order, got {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!(player, P1, "{case}");
            assert_eq!(candidates.len(), 2, "{case}");
            assert_eq!(
                runner
                    .state()
                    .pending_replacement
                    .as_ref()
                    .unwrap()
                    .proposed
                    .affected_object_id(),
                Some(later_host)
            );
            assert!(candidates
                .iter()
                .any(|candidate| candidate.source_id == hyena));
            assert!(candidates
                .iter()
                .any(|candidate| candidate.source_id == spider));
            assert_eq!(zone_changes_of(&events, umbra).len(), 0);
            assert_eq!(destroyed_reports_of(&events, umbra), 0);
            assert_eq!(
                runner.state().objects[&umbra].zone,
                Zone::Battlefield,
                "{case}: approval cannot deliver an Aura early"
            );
            round_trip_staged(&mut runner);
            assert_eq!(
                runner.state().objects[&umbra].zone,
                Zone::Battlefield,
                "{case}: restore preserves the undelivered approval"
            );
            let spider_index = candidates
                .iter()
                .position(|candidate| candidate.source_id == spider)
                .expect("Spider Umbra is offered");
            events.extend(
                runner
                    .act(GameAction::ChooseReplacement {
                        index: spider_index,
                    })
                    .expect("P1 applies Spider Umbra")
                    .events,
            );
            let state = runner.state();
            assert_eq!(state.objects[&later_host].zone, Zone::Battlefield, "{case}");
            assert_eq!(state.objects[&spider].zone, Zone::Graveyard, "{case}");
            // The unchosen Hyena Umbra is itself an enchantment in the
            // population, so Akroma's Vengeance destroys it directly.
            assert_eq!(state.objects[&hyena].zone, Zone::Graveyard, "{case}");
            for aura in [spider, hyena] {
                assert_eq!(zone_changes_of(&events, aura).len(), 1, "{case}");
                assert_eq!(destroyed_reports_of(&events, aura), 1, "{case}");
            }
            assert_eq!(destroyed_reports_of(&events, later_host), 0, "{case}");
        } else {
            events.extend(runner.cast(vengeance).resolve().events().to_vec());
        }
        let state = runner.state();
        assert_eq!(state.objects[&host].zone, Zone::Battlefield, "{case}");
        assert_eq!(state.objects[&umbra].zone, Zone::Graveyard, "{case}");
        assert_eq!(state.objects[&bystander].zone, Zone::Graveyard, "{case}");
        assert_eq!(state.objects[&vengeance].zone, Zone::Graveyard, "{case}");
        let umbra_moves = zone_changes_of(&events, umbra);
        assert_eq!(
            umbra_moves.len(),
            1,
            "{case}: the Aura is put into the graveyard once"
        );
        let GameEvent::ZoneChanged { record, .. } = umbra_moves[0] else {
            unreachable!()
        };
        assert_eq!(
            record
                .trigger_source_context()
                .map(|context| context.identity.reference),
            Some(umbra_identity),
            "{case}: the one occurrence is the battlefield Aura's own incarnation"
        );
        assert_eq!(destroyed_reports_of(&events, host), 0, "{case}");
        assert_eq!(
            destroyed_reports_of(&events, umbra),
            1,
            "{case}: Akroma's Vengeance reports the Aura once"
        );
        assert_eq!(events.iter().filter(|event| matches!(event,
            GameEvent::EffectResolved { kind: EffectKind::DestroyAll, source_id, .. } if *source_id == vengeance)).count(), 1);
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "{case}"
        );
        assert!(state.pending_replacement.is_none(), "{case}");
        assert!(state.resolution_stack.is_empty(), "{case}");
        state
            .resolution_stack
            .validate_at_rest(&state.waiting_for)
            .expect("the population settles");
    }
}

const DAUTHI_VOIDWALKER: &str = "Shadow (This creature can block or be blocked by only creatures with shadow.)\nIf a card would be put into an opponent's graveyard from anywhere, instead exile it with a void counter on it.\n{T}, Sacrifice this creature: Choose an exiled card an opponent owns with a void counter on it. You may play it this turn without paying its mana cost.";
const REST_IN_PEACE_ORACLE: &str = "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";

/// Cast Akroma's Vengeance on a three-player board where P0 controls Dauthi
/// Voidwalker and Rest in Peace and each opponent controls one creature, in
/// the given seat order, before or after P0's permanents. Answer every
/// replacement choice with its first option; return who was asked, in order.
fn vengeance_over_dauthi_and_rest_in_peace(
    opponents_in_battlefield_order: [PlayerId; 2],
    creatures_first: bool,
) -> (Vec<PlayerId>, GameRunner, [ObjectId; 2], [ObjectId; 2]) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let add_permanents = |scenario: &mut GameScenario| {
        [
            scenario
                .add_creature_from_oracle(P0, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER)
                .id(),
            scenario
                .add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE_ORACLE)
                .id(),
        ]
    };
    let mut permanents = None;
    if !creatures_first {
        permanents = Some(add_permanents(&mut scenario));
    }
    let creatures = opponents_in_battlefield_order
        .map(|owner| scenario.add_creature(owner, "Grizzly Bears", 2, 2).id());
    let permanents = permanents.unwrap_or_else(|| add_permanents(&mut scenario));
    let vengeance = zero_cost_spell(&mut scenario, "Akroma's Vengeance", AKROMAS_VENGEANCE);
    let mut runner = scenario.build();
    runner.cast(vengeance).commit();
    let mut asked = Vec::new();
    for _ in 0..24 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { player, .. } => {
                asked.push(player);
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("the asked player answers");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    (asked, runner, creatures, permanents)
}

/// CR 616.1: "If two or more players have to make these choices at the same
/// time, choices are made in APNAP order." Dauthi Voidwalker ("If a card would
/// be put into an opponent's graveyard from anywhere, instead exile it with a
/// void counter on it") and Rest in Peace both apply to each opponent's
/// creature while the whole Vengeance population is consulted before delivery
/// (CR 701.8a: one simultaneous destruction), so P1 and P2 each choose. With
/// P0 active, P1 is asked before P2 whatever the battlefield order of their
/// creatures or of P0's permanents, and every member is destroyed.
#[test]
fn vengeance_never_asks_two_players_out_of_apnap_order() {
    let p2 = PlayerId(2);
    for (seats, creatures_first) in [([p2, P1], false), ([P1, p2], false), ([p2, P1], true)] {
        let case = format!("seats={seats:?} creatures_first={creatures_first}");
        let (asked, runner, creatures, permanents) =
            vengeance_over_dauthi_and_rest_in_peace(seats, creatures_first);
        assert_eq!(asked, vec![P1, p2], "{case}: choices are asked APNAP");
        for creature in creatures {
            assert_eq!(
                runner.state().objects[&creature].zone,
                Zone::Exile,
                "{case}: both replacements apply to the simultaneous destruction"
            );
        }
        for permanent in permanents {
            assert!(
                !runner.state().battlefield.contains(&permanent),
                "{case}: Dauthi and Rest in Peace are destroyed too"
            );
        }
        assert!(runner.state().resolution_stack.is_empty(), "{case}");
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

/// CR 616.1 + CR 702.89a: a choice can sit inside a replacement applied while
/// a member is consulted. P2's Grizzly Bears wears P2's Hyena Umbra, so its
/// armor destroys the Aura instead, and the Aura's own move to P2's graveyard
/// then needs P2 to choose between Dauthi Voidwalker and Rest in Peace. P1's
/// creature, later on the battlefield, needs P1's choice. P1 is still asked
/// first.
#[test]
fn vengeance_orders_a_choice_inside_umbra_armor_apnap() {
    let p2 = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Dauthi Voidwalker", 3, 2, DAUTHI_VOIDWALKER);
    scenario.add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE_ORACLE);
    let bears = scenario.add_creature(p2, "Grizzly Bears", 2, 2).id();
    let umbra = scenario
        .add_enchantment_from_oracle(p2, "Hyena Umbra", HYENA_UMBRA)
        .with_subtypes(vec!["Aura"])
        .id();
    let p1_creature = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let vengeance = zero_cost_spell(&mut scenario, "Akroma's Vengeance", AKROMAS_VENGEANCE);
    let mut runner = scenario.build();
    // Infrastructure exception: preattach the full-Oracle Aura instead of
    // casting it; the destruction population is produced by the public cast.
    engine::game::effects::attach::attach_to(runner.state_mut(), umbra, bears);
    engine::game::layers::flush_layers(runner.state_mut());

    runner.cast(vengeance).commit();
    let mut asked = Vec::new();
    for _ in 0..24 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice { player, .. } => {
                asked.push(player);
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("the asked player answers");
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        }
    }
    assert_eq!(
        asked,
        vec![P1, p2],
        "P1's choice comes before P2's (CR 616.1)"
    );
    let state = runner.state();
    assert_eq!(
        state.objects[&bears].zone,
        Zone::Battlefield,
        "the armor saved it"
    );
    assert_eq!(state.objects[&umbra].zone, Zone::Exile);
    assert_eq!(state.objects[&p1_creature].zone, Zone::Exile);
    assert!(state.resolution_stack.is_empty());
}

const DOOM_BLADE: &str = "Destroy target nonblack creature.";
const LEYLINE_OF_THE_VOID: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf a card would be put into an opponent's graveyard from anywhere, exile it instead.";
const MYCOLOTH: &str = "Devour 2 (As this creature enters, you may sacrifice any number of creatures. It enters with twice that many +1/+1 counters on it.)\nAt the beginning of your upkeep, create a 1/1 green Saproling creature token for each +1/+1 counter on this creature.";

fn staged_owner_at_pause(
    state: &GameState,
) -> Option<&engine::types::game_state::StagedBatchDelivery> {
    state.resolution_stack.iter().find_map(|frame| match frame {
        engine::types::resolution::ResolutionFrame::BatchDelivery(batch) => batch.staged.as_ref(),
        _ => None,
    })
}
fn resolve_prompts_and_triggers(runner: &mut GameRunner, events: Vec<GameEvent>) -> Vec<GameEvent> {
    resolve_prompts_and_triggers_tracking_placements(runner, events, None)
}

// CR 603.3 + CR 603.2c: count distinct actual triggered stack entries, not
// AbilityTriggered bookkeeping events, which require an indexed observer.
fn resolve_prompts_and_triggers_tracking_placements(
    runner: &mut GameRunner,
    mut events: Vec<GameEvent>,
    mut placements: Option<&mut Vec<(ObjectId, ObjectId, Option<GameEvent>)>>,
) -> Vec<GameEvent> {
    for _ in 0..128 {
        if let Some(placements) = placements.as_deref_mut() {
            for entry in &runner.state().stack {
                if let engine::types::game_state::StackEntryKind::TriggeredAbility {
                    trigger_event,
                    ..
                } = &entry.kind
                {
                    if !placements.iter().any(|(id, _, _)| *id == entry.id) {
                        placements.push((entry.id, entry.source_id, trigger_event.clone()));
                    }
                }
            }
        }
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementDecisionOrder { objects, .. } => GameAction::SelectCards {
                cards: vec![objects[0]],
            },
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let legal = &target_slots[selection.current_slot].legal_targets;
                let target = TargetRef::Player(P1);
                assert!(legal.contains(&target));
                GameAction::ChooseTarget {
                    target: Some(target),
                }
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::EffectZoneChoice { .. } => GameAction::SelectCards { cards: vec![] },
            WaitingFor::CipherEncodeChoice { .. } => GameAction::CipherEncode { creature: None },
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => {
                assert!(runner.state().resolution_stack.is_empty());
                return events;
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            other => panic!("unexpected prompt: {other:?}"),
        };
        events.extend(runner.act(action).expect("answer offered prompt").events);
    }
    panic!("resolution did not complete");
}
fn add_redirects(s: &mut GameScenario) {
    s.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    s.add_enchantment_from_oracle(P1, "Leyline of the Void", LEYLINE_OF_THE_VOID);
}

/// CR 701.8a + CR 616.1: singleton terminal follows its redirected arrival once.
#[test]
fn d10_singleton_inner_pause_emits_one_creature_destroyed() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let victim = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    add_redirects(&mut s);
    let doom = zero_cost_spell(&mut s, "Doom Blade", DOOM_BLADE);
    let mut runner = s.build();
    let events = runner
        .cast(doom)
        .target_object(victim)
        .resolve()
        .events()
        .to_vec();
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!("redirect must pause");
    };
    assert_eq!(candidates.len(), 2);
    assert!(staged_owner_at_pause(runner.state()).is_some());
    let expected = engine::types::proposed_event::ProposedEvent::Destroy {
        object_id: victim,
        source: Some(doom),
        cant_regenerate: false,
        applied: std::collections::HashSet::new(),
    };
    for restored in [false, true] {
        if restored {
            round_trip_staged(&mut runner);
        }
        let pending = runner.state().pending_replacement.as_ref().unwrap();
        assert!(matches!(&pending.proposed,
            engine::types::proposed_event::ProposedEvent::ZoneChange {
                object_id, from: Zone::Battlefield, to: Zone::Graveyard, ..
            } if *object_id == victim));
        let WaitingFor::ReplacementChoice {
            player: P0,
            kind: ReplacementChoiceKind::Order,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("victim's redirect order");
        };
        let names: Vec<_> = candidates
            .iter()
            .map(|candidate| runner.state().objects[&candidate.source_id].name.as_str())
            .collect();
        assert!(names.contains(&"Rest in Peace") && names.contains(&"Leyline of the Void"));
        let member = staged_owner_at_pause(runner.state())
            .unwrap()
            .members
            .iter()
            .find(|member| member.identity.object_id == victim)
            .unwrap();
        assert_eq!(member.approved_outer.as_ref(), Some(&expected));
    }
    let answer = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    assert_eq!(
        runner
            .state()
            .pending_replacement
            .as_ref()
            .unwrap()
            .proposed
            .affected_object_id(),
        Some(doom)
    );
    let events = resolve_prompts_and_triggers(
        &mut runner,
        events.into_iter().chain(answer.events).collect(),
    );
    assert_eq!(runner.state().objects[&victim].zone, Zone::Exile);
    assert_eq!(destroyed_reports_of(&events, victim), 1);
    let arrival = events
        .iter()
        .position(|e| matches!(e, GameEvent::ZoneChanged { object_id, .. } if *object_id == victim))
        .unwrap();
    let report = events
        .iter()
        .position(
            |e| matches!(e, GameEvent::CreatureDestroyed { object_id, .. } if *object_id == victim),
        )
        .unwrap();
    assert!(arrival < report);
}

/// Infrastructure: no printed card has two optional source-controlled graveyard
/// redirects. Rest in Peace is the nearest mandatory redirect.
#[test]
fn d11_repeated_ordering_emits_once() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let victim = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let a = s.add_creature(P0, "Watcher A", 1, 1).id();
    let b = s.add_creature(P0, "Watcher B", 1, 1).id();
    let murder = zero_cost_spell(&mut s, "Murder", MURDER);
    let mut runner = s.build();
    for id in [a, b] {
        add_source_authority_optional_replacement(runner.state_mut(), id, "Grizzly Bears");
    }
    let mut events = runner
        .cast(murder)
        .target_object(victim)
        .resolve()
        .events()
        .to_vec();
    for (step, source, answer) in [(0, a, None), (1, a, Some(1)), (2, b, Some(0))] {
        let WaitingFor::ReplacementChoice {
            player,
            kind,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("missing replacement step {step}");
        };
        assert_eq!(*player, P0);
        assert_eq!(
            runner
                .state()
                .pending_replacement
                .as_ref()
                .unwrap()
                .proposed
                .affected_object_id(),
            Some(victim)
        );
        assert_eq!(candidates.len(), 2);
        assert_eq!(
            *kind,
            if step == 0 {
                ReplacementChoiceKind::Order
            } else {
                ReplacementChoiceKind::OptionalBranch
            }
        );
        let index = if let Some(answer) = answer {
            assert!(candidates
                .iter()
                .all(|candidate| candidate.source_id == source));
            answer
        } else {
            assert!(candidates.iter().any(|candidate| candidate.source_id == b));
            candidates
                .iter()
                .position(|candidate| candidate.source_id == a)
                .unwrap()
        };
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index })
                .unwrap()
                .events,
        );
    }
    let events = resolve_prompts_and_triggers(&mut runner, events);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Exile);
    assert_eq!(destroyed_reports_of(&events, victim), 1);
}

// Synthetic battlefield-to-battlefield substitution: no printed card has this
// exact shape. Mycoloth supplies the real post-delivery Devour prompt.
fn self_redirect_to_battlefield() -> ReplacementDefinition {
    ReplacementDefinition::new(ReplacementEvent::Moved)
        .destination_zone(Zone::Graveyard)
        .valid_card(TargetFilter::SelfRef)
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: engine::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                origin: None,
                destination: Zone::Battlefield,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        ))
}
#[test]
fn d14_post_delivery_tail_pause_emits_once() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let snack = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let victim = s
        .add_creature(P0, "Mycoloth", 4, 4)
        .from_oracle_text_with_keywords(&["Devour"], MYCOLOTH)
        .with_replacement_definition(self_redirect_to_battlefield())
        .id();
    let doom = zero_cost_spell(&mut s, "Doom Blade", DOOM_BLADE);
    let mut runner = s.build();
    let paused = runner.cast(doom).target_object(victim).resolve();
    assert!(matches!(
        paused.final_waiting_for(),
        WaitingFor::EffectZoneChoice { .. }
    ));
    assert!(staged_owner_at_pause(paused.state()).is_some());
    assert_eq!(destroyed_reports_of(paused.events(), victim), 0);
    let events = resolve_prompts_and_triggers(&mut runner, paused.events().to_vec());
    for id in [victim, snack] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
    assert_eq!(destroyed_reports_of(&events, victim), 1);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::ZoneChanged { object_id, .. } if *object_id == victim)));
}

/// CR 702.89a: outer prevention reports only the chosen Aura, not the host.
#[test]
fn d16_outer_prevention_stays_silent() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let host = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let a = s
        .add_enchantment_from_oracle(P0, "Hyena Umbra", HYENA_UMBRA)
        .with_subtypes(vec!["Aura"])
        .id();
    let b = s
        .add_enchantment_from_oracle(P0, "Spider Umbra", SPIDER_UMBRA)
        .with_subtypes(vec!["Aura"])
        .id();
    let doom = zero_cost_spell(&mut s, "Doom Blade", DOOM_BLADE);
    let mut runner = s.build();
    for id in [a, b] {
        engine::game::effects::attach::attach_to(runner.state_mut(), id, host);
    }
    engine::game::layers::flush_layers(runner.state_mut());
    let mut events = runner
        .cast(doom)
        .target_object(host)
        .resolve()
        .events()
        .to_vec();
    let WaitingFor::ReplacementChoice {
        player,
        kind: ReplacementChoiceKind::Order,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("armor order");
    };
    assert_eq!(*player, P0);
    assert_eq!(
        runner
            .state()
            .pending_replacement
            .as_ref()
            .unwrap()
            .proposed
            .affected_object_id(),
        Some(host)
    );
    assert_eq!(candidates.len(), 2);
    assert!(candidates.iter().any(|candidate| candidate.source_id == b));
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id == a)
        .unwrap();
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .unwrap()
            .events,
    );
    let events = resolve_prompts_and_triggers(&mut runner, events);
    assert_eq!(runner.state().objects[&host].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&a].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&b].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&b].attached_to,
        Some(engine::game::game_object::AttachTarget::Object(host))
    );
    assert_eq!(destroyed_reports_of(&events, host), 0);
    assert_eq!(destroyed_reports_of(&events, a), 1);
    assert_eq!(destroyed_reports_of(&events, b), 0);
    assert_eq!(zone_changes_of(&events, a).len(), 1);
    assert!(events.iter().any(|event| matches!(event, GameEvent::CreatureDestroyed { object_id, source_id: Some(source), .. } if *object_id == a && *source == doom)));
    assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::EffectResolved { kind: EffectKind::Destroy, source_id, .. } if *source_id == doom)).count(), 1);
}
#[test]
fn d17_non_destroy_graveyard_move_emits_no_destroyed() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.add_enchantment_from_oracle(P0, "Rest in Peace", REST_IN_PEACE);
    let cards = [
        s.add_card_to_library_top(P0, "Forest"),
        s.add_card_to_library_top(P0, "Island"),
        s.add_card_to_library_top(P0, "Swamp"),
    ];
    let oracle = "Target player mills three cards.\nCipher (Then you may exile this spell card encoded on a creature you control. Whenever that creature deals combat damage to a player, its controller may cast a copy of the encoded card without paying its mana cost.)";
    let mill = s
        .add_spell_to_hand_from_oracle(P0, "Paranoid Delusions", false, oracle)
        .from_oracle_text_with_keywords(&["Cipher"], oracle)
        .with_mana_cost(engine::types::mana::ManaCost::zero())
        .id();
    let mut runner = s.build();
    let outcome = runner.cast(mill).target_player(P0).resolve();
    let events = resolve_prompts_and_triggers(&mut runner, outcome.events().to_vec());
    for id in cards {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
        assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::ZoneChanged { object_id, from: Some(Zone::Library), to: Zone::Exile, .. } if *object_id == id)).count(), 1);
    }
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::Milled { .. }))
            .count(),
        3
    );
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::CreatureDestroyed { .. })));
    assert!(events.iter().any(|event| matches!(event, GameEvent::EffectResolved { kind: EffectKind::Mill, source_id, .. } if *source_id == mill)));
}
#[test]
fn d18_pausable_singleton_is_staged_and_no_pause_singleton_is_not() {
    for shield in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let victim = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
        if shield {
            s.with_counter(victim, CounterType::Shield, 1);
        }
        let murder = zero_cost_spell(&mut s, "Murder", MURDER);
        let mut runner = s.build();
        let (outcome, work) = engine::game::replacement::measure_replacement_work(|| {
            runner.cast(murder).target_object(victim).resolve()
        });
        assert_eq!(work.destroy_stagings, u64::from(shield));
        assert_eq!(work.pause_probes, 1);
        assert_eq!(
            zone_of(&outcome, victim),
            if shield {
                Zone::Battlefield
            } else {
                Zone::Graveyard
            }
        );
        assert_eq!(destroyed_events(&outcome), usize::from(!shield));
        assert!(matches!(
            outcome.final_waiting_for(),
            WaitingFor::Priority { .. }
        ));
        if shield {
            assert_eq!(
                outcome.state().objects[&victim]
                    .counters(Reader::Outside)
                    .get(&CounterType::Shield)
                    .copied()
                    .unwrap_or_default(),
                0
            );
        }
    }
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let victim = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    add_redirects(&mut s);
    let murder = zero_cost_spell(&mut s, "Murder", MURDER);
    let mut runner = s.build();
    let (outcome, work) = engine::game::replacement::measure_replacement_work(|| {
        runner.cast(murder).target_object(victim).resolve()
    });
    assert_eq!(work.destroy_stagings, 1);
    assert_eq!(work.pause_probes, 1);
    assert!(staged_owner_at_pause(outcome.state()).is_some());
    let events = resolve_prompts_and_triggers(&mut runner, outcome.events().to_vec());
    assert_eq!(destroyed_reports_of(&events, victim), 1);
}

/// CR 701.8a: Reckless Spite's single instruction has two public targets;
/// its following printed instruction loses five life.
#[test]
fn targeted_multi_destroy_skips_pause_probe() {
    use engine::types::mana::{ManaType, ManaUnit};
    let db =
        engine::database::card_db::CardDatabase::from_integration_fixture_typing_faces_on_read()
            .unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let a = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let b = s.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let spite = s.add_real_card(P0, "Reckless Spite", Zone::Hand, &db);
    s.with_mana_pool(
        P0,
        (0..3)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = s.build();
    let life = runner.state().players[0].life;
    let (outcome, work) = engine::game::replacement::measure_replacement_work(|| {
        runner.cast(spite).target_objects(&[a, b]).resolve()
    });
    assert_eq!(work.pause_probes, 0);
    assert_eq!(work.destroy_stagings, 1);
    assert_eq!(work.staged_outer_consults, 2);
    assert_eq!(work.staged_inner_consults, 2);
    assert_eq!(
        [
            work.staged_zone_move_consults,
            work.staged_held_reconsults,
            work.armor_admission_entries,
            work.reconciliation_entries,
            work.reconciliation_member_visits,
            work.destruction_index_builds,
            work.destruction_index_lookups
        ],
        [0; 7]
    );
    let events = resolve_prompts_and_triggers(&mut runner, outcome.events().to_vec());
    for id in [a, b] {
        assert!(runner.state().players[1].graveyard.contains(&id));
        assert_eq!(zone_changes_of(&events, id).len(), 1);
        assert_eq!(destroyed_reports_of(&events, id), 1);
        assert!(events.iter().any(|event| matches!(event, GameEvent::CreatureDestroyed { object_id, source_id: Some(source), .. } if *object_id == id && *source == spite)));
    }
    assert_eq!(runner.state().players[0].life, life - 5);
    assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::EffectResolved { kind: EffectKind::Destroy, source_id, .. } if *source_id == spite)).count(), 1);
}

/// CR 701.8a: Decree's independent DestroyAll completes before its printed
/// destruction-count draw. No return-result declaration supplies the owner.
#[test]
fn decree_singleton_standalone_skips_pause_probe() {
    use engine::types::mana::{ManaType, ManaUnit};
    let db =
        engine::database::card_db::CardDatabase::from_integration_fixture_typing_faces_on_read()
            .unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bear = s.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let top = s.add_card_to_library_top(P0, "Island");
    let decree = s.add_real_card(P0, "Decree of Pain", Zone::Hand, &db);
    s.with_mana_pool(
        P0,
        (0..8)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = s.build();
    let committed = runner.cast(decree).commit();
    let mut events = committed.events().to_vec();
    let entry = runner.state().stack.last().unwrap();
    let engine::types::game_state::StackEntryKind::Spell {
        ability: Some(ability),
        ..
    } = &entry.kind
    else {
        panic!("Decree spell")
    };
    assert!(ability.declares_return_result.is_none());
    assert_eq!(
        ability.instruction_join,
        Some(engine::types::ability::InstructionJoin::Own)
    );
    assert_eq!(
        ability.sub_ability.as_ref().unwrap().instruction_join,
        Some(engine::types::ability::InstructionJoin::Own)
    );
    let ((), work) = engine::game::replacement::measure_replacement_work(|| {
        events = resolve_prompts_and_triggers(&mut runner, std::mem::take(&mut events));
    });
    assert_eq!(work.pause_probes, 0);
    assert_eq!(work.destroy_stagings, 1);
    assert_eq!(work.staged_outer_consults, 1);
    assert_eq!(work.staged_inner_consults, 1);
    assert_eq!(
        [
            work.staged_zone_move_consults,
            work.staged_held_reconsults,
            work.armor_admission_entries,
            work.reconciliation_entries,
            work.reconciliation_member_visits,
            work.destruction_index_builds,
            work.destruction_index_lookups
        ],
        [0; 7]
    );
    assert!(runner.state().players[1].graveyard.contains(&bear));
    assert!(runner.state().players[0].hand.contains(&top));
    assert_eq!(zone_changes_of(&events, bear).len(), 1);
    assert_eq!(destroyed_reports_of(&events, bear), 1);
    assert!(events.iter().any(|event| matches!(event, GameEvent::CreatureDestroyed { object_id, source_id: Some(source), .. } if *object_id == bear && *source == decree)));
    let completions: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::EffectResolved {
                kind, source_id, ..
            } if *source_id == decree => Some(*kind),
            _ => None,
        })
        .collect();
    assert_eq!(completions, [EffectKind::DestroyAll, EffectKind::Draw]);
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::CardDrawn { player_id: P0, .. }))
            .count(),
        1
    );
}
#[test]
fn d22_nested_umbra_destruction_reports_once() {
    for redirects in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let host = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
        let aura = s
            .add_enchantment_from_oracle(P0, "Hyena Umbra", HYENA_UMBRA)
            .with_subtypes(vec!["Aura"])
            .id();
        if redirects {
            add_redirects(&mut s);
        }
        let doom = zero_cost_spell(&mut s, "Doom Blade", DOOM_BLADE);
        let mut runner = s.build();
        engine::game::effects::attach::attach_to(runner.state_mut(), aura, host);
        engine::game::layers::flush_layers(runner.state_mut());
        let outcome = runner.cast(doom).target_object(host).resolve();
        if redirects {
            assert!(matches!(
                outcome.final_waiting_for(),
                WaitingFor::ReplacementChoice { .. }
            ));
            assert_eq!(destroyed_reports_of(outcome.events(), aura), 0);
        }
        let events = resolve_prompts_and_triggers(&mut runner, outcome.events().to_vec());
        assert_eq!(
            runner.state().objects[&aura].zone,
            if redirects {
                Zone::Exile
            } else {
                Zone::Graveyard
            }
        );
        assert_eq!(runner.state().objects[&host].zone, Zone::Battlefield);
        assert_eq!(destroyed_reports_of(&events, host), 0);
        assert_eq!(destroyed_reports_of(&events, aura), 1);
    }
}

// Infrastructure observers: no printed card has exactly these report-only
// gain-life abilities. Blood Artist supplies the nearest real death observer;
// these isolate Destroyed versus LTB without claiming new card support.
fn death_watcher() -> TriggerDefinition {
    TriggerDefinition::new(TriggerMode::Destroyed)
        .valid_card(TargetFilter::Typed(TypedFilter::creature()))
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 1 },
                player: TargetFilter::Controller,
            },
        ))
}
fn leaves_battlefield_watcher() -> TriggerDefinition {
    TriggerDefinition::new(TriggerMode::ChangesZone)
        .origin(Zone::Battlefield)
        .valid_card(TargetFilter::Typed(TypedFilter::creature()))
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::GainLife {
                amount: QuantityExpr::Fixed { value: 2 },
                player: TargetFilter::Controller,
            },
        ))
}
fn add_watcher(s: &mut GameScenario, name: &str, trigger: TriggerDefinition) -> ObjectId {
    s.add_creature(P0, name, 0, 2)
        .with_trigger_definition(trigger)
        .id()
}
fn paused_sba_pair(zero: bool, watcher: bool) -> (GameRunner, [ObjectId; 2], Vec<GameEvent>) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let a = s
        .add_creature(
            P0,
            "Grizzly Bears",
            if zero { 0 } else { 2 },
            if zero { 0 } else { 2 },
        )
        .id();
    let b = s.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    if watcher {
        add_watcher(&mut s, "Destroyed observer", death_watcher());
    }
    add_redirects(&mut s);
    let mut runner = s.build();
    if !zero {
        runner
            .state_mut()
            .objects
            .get_mut(&a)
            .unwrap()
            .set_damage_marked(2);
    }
    runner
        .state_mut()
        .objects
        .get_mut(&b)
        .unwrap()
        .set_damage_marked(2);
    let mut events = vec![];
    check_state_based_actions(runner.state_mut(), &mut events);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementDecisionOrder { .. } | WaitingFor::ReplacementChoice { .. }
    ));
    assert_eq!(
        staged_owner_at_pause(runner.state()).unwrap().members.len(),
        2
    );
    for id in [a, b] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
    }
    (runner, [a, b], events)
}
#[test]
fn d12_sba_lethal_death_emits_source_none_once() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let victim = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    add_redirects(&mut s);
    let mut runner = s.build();
    runner
        .state_mut()
        .objects
        .get_mut(&victim)
        .unwrap()
        .set_damage_marked(2);
    let mut events = vec![];
    check_state_based_actions(runner.state_mut(), &mut events);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    let member = &staged_owner_at_pause(runner.state()).unwrap().members[0];
    let engine::types::game_state::StagedMemberOperation::Destroy(operation) = member.operation
    else {
        panic!("lethal death is destruction");
    };
    assert_eq!(operation.source, None);
    let events = resolve_prompts_and_triggers(&mut runner, events);
    assert_eq!(runner.state().objects[&victim].zone, Zone::Exile);
    assert_eq!(destroyed_reports_of(&events, victim), 1);
    assert!(events.iter().any(|e| matches!(e, GameEvent::CreatureDestroyed { object_id, source_id: None, .. } if *object_id == victim)));
}
#[test]
fn d13_sba_batch_pause_collects_destroyed_trigger() {
    let (mut runner, ids, events) = paused_sba_pair(false, true);
    let life = runner.state().players[0].life;
    let events = resolve_prompts_and_triggers(&mut runner, events);
    for id in ids {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
        assert_eq!(destroyed_reports_of(&events, id), 1);
    }
    assert_eq!(runner.state().players[0].life, life + 2);
}
fn find_staged_batch_payload(value: &mut serde_json::Value) -> Option<&mut serde_json::Value> {
    if value.get("staged").is_some_and(|s| !s.is_null()) && value.get("completion").is_some() {
        return Some(value);
    }
    match value {
        serde_json::Value::Object(map) => map.values_mut().find_map(find_staged_batch_payload),
        serde_json::Value::Array(items) => items.iter_mut().find_map(find_staged_batch_payload),
        _ => None,
    }
}
fn checked_restore_error(wire: serde_json::Value) -> Option<String> {
    let persisted = match serde_json::from_value::<PersistedGameState>(wire) {
        Ok(p) => p,
        Err(e) => return Some(e.to_string()),
    };
    let prepared = match persisted.prepare_for_restore(PersistedRestoreFinalization::Immediate) {
        Ok(p) => p,
        Err(e) => return Some(format!("{e:?}")),
    };
    match prepared.finalize_immediately() {
        Err(e) => Some(format!("{e:?}")),
        Ok(state) => state
            .resolution_stack
            .validate(&state.waiting_for)
            .err()
            .map(|e| format!("{e:?}")),
    }
}
#[test]
fn d20_mixed_sba_pause_round_trips_and_zero_toughness_stays_silent() {
    let mut empty = GameScenario::new().build();
    let mut events = vec![];
    check_state_based_actions(empty.state_mut(), &mut events);
    assert!(staged_owner_at_pause(empty.state()).is_none());
    let (mut runner, [zero, lethal], events) = paused_sba_pair(true, false);
    let staged = staged_owner_at_pause(runner.state()).unwrap();
    assert!(matches!(
        staged
            .members
            .iter()
            .find(|m| m.identity.object_id == zero)
            .unwrap()
            .operation,
        engine::types::game_state::StagedMemberOperation::ZoneMove
    ));
    let mut foreign_s = GameScenario::new();
    foreign_s.at_phase(Phase::PreCombatMain);
    let victim = foreign_s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    add_redirects(&mut foreign_s);
    let day = zero_cost_spell(&mut foreign_s, "Day of Judgment", DAY_OF_JUDGMENT);
    let mut foreign = foreign_s.build();
    foreign.cast(day).resolve();
    assert_eq!(foreign.state().objects[&victim].zone, Zone::Battlefield);
    let mut wire =
        serde_json::to_value(PersistedGameState::capture(foreign.state().clone())).unwrap();
    let completion = find_staged_batch_payload(&mut wire).unwrap()["completion"].clone();
    let mut crafted =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    find_staged_batch_payload(&mut crafted).unwrap()["completion"] = completion;
    assert!(checked_restore_error(crafted).is_some());
    round_trip_staged(&mut runner);
    let events = resolve_prompts_and_triggers(&mut runner, events);
    for id in [zero, lethal] {
        assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    }
    assert_eq!(destroyed_reports_of(&events, zero), 0);
    assert_eq!(destroyed_reports_of(&events, lethal), 1);
}
#[test]
fn d21_unpaused_sba_iteration_stamp_does_not_double_fire() {
    unpaused_sba_iteration_stamp(false);
}

#[test]
fn d21_unpaused_sba_iteration_restamps_an_already_claimed_departure() {
    unpaused_sba_iteration_stamp(true);
}

fn unpaused_sba_iteration_stamp(with_delayed_watcher: bool) {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let victim = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    // Jace starts with one loyalty; public Arc Trail removes it.
    let db =
        engine::database::card_db::CardDatabase::from_integration_fixture_typing_faces_on_read()
            .unwrap();
    let walker = s.add_real_card(P0, "Jace Beleren", Zone::Battlefield, &db);
    let destroyed_watcher = add_watcher(&mut s, "Destroyed observer", death_watcher());
    let ltb_watcher = add_watcher(&mut s, "LTB observer", leaves_battlefield_watcher());
    s.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    let trail = s.add_real_card(P0, "Arc Trail", Zone::Hand, &db);
    // Printed Oracle verified in integration_cards/a.jsonl:
    // "Target creature gets +2/+0 until end of turn. When that creature dies
    // this turn, you draw a card."
    // Rest in Peace keeps this watcher live without firing it. Its presence
    // makes the SBA owner collect and claim the departure before Jace leaves.
    let delayed_watcher =
        with_delayed_watcher.then(|| s.add_real_card(P0, "A Good Day to Die", Zone::Hand, &db));
    s.with_mana_pool(
        P0,
        [
            engine::types::mana::ManaType::Red,
            engine::types::mana::ManaType::Colorless,
        ]
        .into_iter()
        .chain(with_delayed_watcher.then_some(engine::types::mana::ManaType::Black))
        .map(|color| engine::types::mana::ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = s.build();
    if let Some(watcher) = delayed_watcher {
        runner.cast(watcher).target_object(victim).resolve();
        let watchers: Vec<_> = runner
            .state()
            .delayed_triggers
            .iter()
            .filter(|trigger| trigger.source_id == watcher)
            .collect();
        assert_eq!(watchers.len(), 1);
        assert_eq!(
            watchers[0]
                .ability
                .context
                .delayed_watch_incarnation
                .expect("the printed spell pins its watched creature")
                .object_id,
            victim
        );
        assert!(runner.state().stack.is_empty());
        assert!(runner.state().resolution_stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
    let object = runner.state_mut().objects.get_mut(&walker).unwrap();
    object.set_loyalty(Some(1));
    object
        .counters_mut(Reader::Outside)
        .insert(CounterType::Loyalty, 1);
    let life = runner.state().players[0].life;
    let mut events = runner
        .cast(trail)
        .target_objects(&[victim, walker])
        .commit()
        .events()
        .to_vec();
    let mut placements = Vec::new();
    events = resolve_prompts_and_triggers_tracking_placements(
        &mut runner,
        events,
        Some(&mut placements),
    );
    assert!(events.iter().any(|event| matches!(event, GameEvent::ZoneChanged { object_id, record, .. } if *object_id == victim && record.co_departed.contains(&walker))));
    for (target, amount) in [(victim, 2), (walker, 1)] {
        assert_eq!(events.iter().filter(|event| matches!(event, GameEvent::DamageDealt { source_id, target: TargetRef::Object(id), amount: actual, .. } if *source_id == trail && *id == target && *actual == amount)).count(), 1);
    }
    assert_eq!(destroyed_reports_of(&events, victim), 1);
    assert_eq!(destroyed_reports_of(&events, walker), 0);
    for source in [destroyed_watcher, ltb_watcher] {
        let firings: Vec<_> = placements
            .iter()
            .filter(|(_, id, _)| *id == source)
            .collect();
        assert_eq!(firings.len(), 1);
        match firings[0]
            .2
            .as_ref()
            .expect("production trigger carries its cause")
        {
            GameEvent::CreatureDestroyed { object_id, .. }
            | GameEvent::ZoneChanged { object_id, .. } => assert_eq!(*object_id, victim),
            unexpected => panic!("wrong watcher cause: {unexpected:?}"),
        }
    }
    if with_delayed_watcher {
        use engine::game::triggers::ConsumedTriggerEventScope;
        use engine::types::resolved_commands::{ResolvedRulesCommand, ResolvedTriggerCollection};

        // Journal entries preserve the claim as first published, before the
        // final iteration stamp. Live claims are cleared at the public action
        // boundary; the queued LTB cause below retains that occurrence's copy.
        let claims: Vec<_> = runner
            .state()
            .resolved_rules_journal
            .entries()
            .iter()
            .filter_map(|entry| match &entry.command {
                Some(ResolvedRulesCommand::TriggerCollection(command)) => {
                    match &command.collection {
                        ResolvedTriggerCollection::ConsumeBeforePriority { occurrences } => {
                            Some(occurrences.as_slice())
                        }
                        ResolvedTriggerCollection::DeferPending { .. }
                        | ResolvedTriggerCollection::Withdraw(_)
                        | ResolvedTriggerCollection::Rewrite(_)
                        | ResolvedTriggerCollection::CaptureLki { .. }
                        | ResolvedTriggerCollection::LinkedExile { .. }
                        | ResolvedTriggerCollection::BoundaryMark { .. }
                        | ResolvedTriggerCollection::Hold { .. }
                        | ResolvedTriggerCollection::Release => None,
                    }
                }
                _ => None,
            })
            .flatten()
            .filter(|claim| {
                matches!(
                    &claim.event,
                    GameEvent::ZoneChanged {
                        object_id,
                        from: Some(Zone::Battlefield),
                        to: Zone::Exile,
                        ..
                    } if *object_id == victim
                )
            })
            .collect();
        assert_eq!(claims.len(), 1, "the SBA owner claimed this departure");
        assert_eq!(claims[0].scope, ConsumedTriggerEventScope::AllCollectors);
        let GameEvent::ZoneChanged { record, .. } = &claims[0].event else {
            unreachable!("filtered departure claim");
        };
        assert!(
            !record.co_departed.contains(&walker),
            "the claim was published before Jace's departure joined the iteration"
        );
        let cause = placements
            .iter()
            .find(|(_, source, _)| *source == ltb_watcher)
            .and_then(|(_, _, cause)| cause.as_ref())
            .expect("the claimed departure reaches its ordinary LTB observer");
        let GameEvent::ZoneChanged {
            object_id, record, ..
        } = cause
        else {
            panic!("LTB observer must retain the claimed departure");
        };
        assert_eq!(*object_id, victim);
        assert!(
            record.co_departed.contains(&walker),
            "the already-collected occurrence must receive the final SBA stamp"
        );
        assert_eq!(
            runner
                .state()
                .delayed_triggers
                .iter()
                .filter(|trigger| Some(trigger.source_id) == delayed_watcher)
                .count(),
            1,
            "Rest in Peace prevents the watched death, not the early collection"
        );
    }
    assert_eq!(runner.state().players[0].life, life + 3);
}
#[test]
fn d27_sba_battlefield_redirect_scrubs_damage_and_settles_once() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let victim = s
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_replacement_definition(self_redirect_to_battlefield())
        .id();
    let mut runner = s.build();
    let object = runner.state_mut().objects.get_mut(&victim).unwrap();
    object.set_damage_marked(2);
    object.dealt_deathtouch_damage = true;
    let mut events = vec![];
    let (_, work) = engine::game::replacement::measure_replacement_work(|| {
        check_state_based_actions(runner.state_mut(), &mut events)
    });
    assert_eq!(work.destroy_stagings, 1);
    assert_eq!(destroyed_reports_of(&events, victim), 1);
    assert_eq!(
        runner.state().objects[&victim].damage_marked(Reader::Outside),
        0
    );
    assert!(!runner.state().objects[&victim].dealt_deathtouch_damage);
    assert!(!events
        .iter()
        .any(|e| matches!(e, GameEvent::ZoneChanged { object_id, .. } if *object_id == victim)));
}
#[test]
fn d28_pending_sba_completion_with_settled_deaths_is_rejected() {
    let (runner, ids, _) = paused_sba_pair(false, false);
    let wire = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    assert!(checked_restore_error(wire.clone()).is_none());
    let mut crafted = wire;
    find_staged_batch_payload(&mut crafted).unwrap()["completion"]
        ["StateBasedDestroyPopulationSettled"]["settled_deaths"] = serde_json::json!(ids);
    assert!(checked_restore_error(crafted)
        .unwrap()
        .contains("settled deaths"));
}
#[test]
fn d29_delayed_dies_watcher_fires_once_across_pause_save_and_resume() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let victim = s.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let watcher = s
        .add_creature(P0, "Delayed observer", 1, 1)
        .with_replacement_definition(source_authority_optional_replacement("Grizzly Bears"))
        .id();
    let mut runner = s.build();
    // Infrastructure delayed occurrence fixture; Together Forever is the nearest
    // printed incarnation-bound watcher, not a claim about this gain-life ability.
    runner
        .state_mut()
        .delayed_triggers
        .push(DelayedTrigger::new(
            DelayedTriggerCondition::WhenDies {
                filter: TargetFilter::SpecificObject { id: victim },
                lifetime: DelayedTriggerLifetime::Persistent,
            },
            Box::new(ResolvedAbility::new(
                Effect::GainLife {
                    amount: QuantityExpr::Fixed { value: 2 },
                    player: TargetFilter::Controller,
                },
                vec![],
                watcher,
                P0,
            )),
            P0,
            watcher,
            true,
        ));
    runner
        .state_mut()
        .objects
        .get_mut(&victim)
        .unwrap()
        .set_damage_marked(2);
    let life = runner.state().players[0].life;
    let mut events = vec![];
    check_state_based_actions(runner.state_mut(), &mut events);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert_eq!(destroyed_reports_of(&events, victim), 0);
    round_trip_staged(&mut runner);
    let answer = runner
        .act(GameAction::ChooseReplacement { index: 1 })
        .unwrap();
    assert_eq!(runner.state().objects[&victim].zone, Zone::Graveyard);
    assert_eq!(destroyed_reports_of(&answer.events, victim), 1);
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, watcher);
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].life, life + 2);
    assert!(runner.state().delayed_triggers.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

// Typed printed ETB infrastructure; no Bane of Progress parser-support claim.
// Oracle: When this creature enters, destroy all artifacts and enchantments.
// Put a +1/+1 counter on this creature for each permanent destroyed this way.
fn bane_etb() -> TriggerDefinition {
    use engine::types::ability::{QuantityRef, TypeFilter};
    let destroy = AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::DestroyAll {
            target: TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::AnyOf(vec![
                    TypeFilter::Artifact,
                    TypeFilter::Enchantment,
                ])],
                controller: None,
                properties: vec![],
            }),
            cant_regenerate: false,
        },
    )
    .sub_ability(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::PutCounter {
            counter_type: CounterType::Plus1Plus1,
            count: QuantityExpr::Ref {
                qty: QuantityRef::TrackedSetSize,
            },
            target: TargetFilter::SelfRef,
        },
    ));
    TriggerDefinition::new(TriggerMode::ChangesZone)
        .valid_card(TargetFilter::SelfRef)
        .destination(Zone::Battlefield)
        .execute(destroy)
}
fn bane_count_case(rest_in_peace: bool) {
    use engine::types::mana::{ManaType, ManaUnit};
    let db =
        engine::database::card_db::CardDatabase::from_integration_fixture_typing_faces_on_read()
            .unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let artist = s.add_real_card(P0, "Blood Artist", Zone::Battlefield, &db);
    let darksteel = s.add_real_card(P1, "Darksteel Myr", Zone::Battlefield, &db);
    let battlesphere = s.add_real_card(P1, "Myr Battlesphere", Zone::Hand, &db);
    let leyline = s.add_real_card(P0, "Leyline of the Void", Zone::Battlefield, &db);
    let rip = rest_in_peace.then(|| s.add_real_card(P0, "Rest in Peace", Zone::Battlefield, &db));
    let bane = s
        .add_creature_to_hand(P0, "Bane of Progress", 2, 2)
        .with_trigger_definition(bane_etb())
        .id();
    s.with_mana_pool(
        P1,
        (0..7)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = s.build();
    // Fixture starts at P1's legal main-phase cast, then P0's main-phase cast.
    runner.state_mut().active_player = P1;
    runner.state_mut().priority_player = P1;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    runner.cast(battlesphere).resolve();
    let tokens: Vec<_> = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &runner.state().objects[id];
            object.is_token && object.card_types.subtypes.iter().any(|s| s == "Myr")
        })
        .collect();
    assert_eq!(tokens.len(), 4);
    runner.state_mut().active_player = P0;
    runner.state_mut().priority_player = P0;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
    // Leave Artist targeting to the public-choice driver below; an eager
    // resolve without a player intent would stop at its required target slot.
    let mut events = if rest_in_peace {
        runner.cast(bane).resolve().events().to_vec()
    } else {
        runner.cast(bane).commit().events().to_vec()
    };
    if rest_in_peace {
        if let WaitingFor::ReplacementDecisionOrder { objects, .. } =
            runner.state().waiting_for.clone()
        {
            let pick = *objects
                .iter()
                .find(|id| **id == battlesphere || tokens.contains(id))
                .expect("P1 member decision");
            events.extend(
                runner
                    .act(GameAction::SelectCards { cards: vec![pick] })
                    .unwrap()
                    .events,
            );
        }
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = &runner.state().waiting_for
        else {
            panic!("competing graveyard redirects");
        };
        assert_eq!(*player, P1);
        assert!(candidates.iter().any(|c| c.source_id == leyline));
        assert!(candidates.iter().any(|c| Some(c.source_id) == rip));
        round_trip_staged(&mut runner);
    }
    let mut placements = Vec::new();
    let events = resolve_prompts_and_triggers_tracking_placements(
        &mut runner,
        events,
        Some(&mut placements),
    );
    let expected = if rest_in_peace { 7 } else { 6 };
    assert_eq!(
        runner.state().objects[&bane]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied(),
        Some(expected)
    );
    assert_eq!(runner.state().objects[&darksteel].zone, Zone::Battlefield);
    assert_eq!(destroyed_reports_of(&events, darksteel), 0);
    assert_eq!(runner.state().objects[&battlesphere].zone, Zone::Exile);
    for id in tokens {
        assert_eq!(destroyed_reports_of(&events, id), 1);
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::CreatureDestroyed {
            object_id, source_id: Some(source),
            ..
        } if *object_id == id && *source == bane)));
        assert!(events.iter().any(|e| matches!(e, GameEvent::ZoneChanged { object_id, from: Some(Zone::Battlefield), to, .. }
            if *object_id == id && *to == if rest_in_peace { Zone::Exile } else { Zone::Graveyard })));
    }
    assert_eq!(
        runner.state().objects[&leyline].zone,
        if rest_in_peace {
            Zone::Exile
        } else {
            Zone::Graveyard
        }
    );
    assert_eq!(
        runner.state().players[0].life,
        if rest_in_peace { 20 } else { 24 }
    );
    assert_eq!(
        runner.state().players[1].life,
        if rest_in_peace { 20 } else { 16 }
    );
    assert_eq!(
        placements
            .iter()
            .filter(|(_, source, _)| *source == artist)
            .count(),
        if rest_in_peace { 0 } else { 4 }
    );
    for id in [battlesphere, leyline].into_iter().chain(rip) {
        assert_eq!(destroyed_reports_of(&events, id), 1);
        assert!(events.iter().any(|e| matches!(e, GameEvent::CreatureDestroyed { object_id, source_id: Some(source), .. } if *object_id == id && *source == bane)));
    }
}
#[test]
fn bane_of_progress_counts_exiled_destructions_but_not_indestructible_survivors() {
    bane_count_case(true);
}
#[test]
fn card_only_exile_preserves_myr_token_deaths_and_banes_count() {
    bane_count_case(false);
}

// Gitrog's complete Oracle (only the last ability is installed as typed infrastructure):
// Deathtouch
// At the beginning of your upkeep, sacrifice The Gitrog Monster unless you sacrifice a land.
// You may play an additional land on each of your turns.
// Whenever one or more land cards are put into your graveyard from anywhere, draw a card.
#[test]
fn gitrog_batches_land_deaths_while_death_frenzy_counts_each_after_restore() {
    use engine::types::ability::{FilterProp, TypeFilter};
    use engine::types::card_type::Supertype;
    use engine::types::mana::{ManaType, ManaUnit};
    let db =
        engine::database::card_db::CardDatabase::from_integration_fixture_typing_faces_on_read()
            .unwrap();
    for hostile in [false, true] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.with_library_top(P0, &["Forest", "Island", "Swamp"]);
        let mut trigger = TriggerDefinition::new(TriggerMode::ChangesZone)
            .destination(Zone::Graveyard)
            .valid_card(TargetFilter::Typed(TypedFilter {
                type_filters: vec![TypeFilter::Card, TypeFilter::Land],
                controller: None,
                properties: vec![FilterProp::Owned {
                    controller: ControllerRef::You,
                }],
            }))
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Draw {
                    count: QuantityExpr::Fixed { value: 1 },
                    target: TargetFilter::Controller,
                },
            ));
        trigger.batched = true;
        let gitrog = s
            .add_creature(P0, "The Gitrog Monster", 6, 6)
            .with_trigger_definition(trigger)
            .id();
        let a = s.add_real_card(P0, "Mishra's Factory", Zone::Battlefield, &db);
        let b = s.add_real_card(
            if hostile { P1 } else { P0 },
            "Mishra's Factory",
            Zone::Battlefield,
            &db,
        );
        let giant = s.add_creature(P1, "Hill Giant", 3, 3).id();
        let leylines = [
            s.add_real_card(P0, "Leyline of the Void", Zone::Battlefield, &db),
            s.add_real_card(P0, "Leyline of the Void", Zone::Battlefield, &db),
        ];
        let frenzy = s.add_real_card(P0, "Death Frenzy", Zone::Hand, &db);
        let pyro = zero_cost_spell(
            &mut s,
            "Pyroclasm",
            "Pyroclasm deals 2 damage to each creature.",
        );
        s.with_mana_pool(
            P0,
            [ManaType::Black, ManaType::Green]
                .into_iter()
                .chain([ManaType::Colorless; 5])
                .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
                .collect(),
        );
        s.with_mana_pool(
            P1,
            vec![ManaUnit::new(
                ManaType::Colorless,
                ObjectId(0),
                false,
                vec![],
            )],
        );
        let mut runner = s.build();
        assert_ne!(leylines[0], leylines[1]);
        for id in leylines {
            let object = &runner.state().objects[&id];
            assert_eq!(object.zone, Zone::Battlefield);
            assert_eq!(object.controller, P0);
            assert!(!object.card_types.supertypes.contains(&Supertype::Legendary));
        }
        runner.cast(frenzy).resolve();
        assert!(runner
            .state()
            .delayed_triggers
            .iter()
            .any(|d| d.source_id == frenzy));
        assert_eq!(
            runner.state().objects[&giant].toughness(Reader::Outside),
            Some(1)
        );
        runner.activate(a, 1).resolve();
        if hostile {
            runner.state_mut().priority_player = P1;
            runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
        }
        runner.activate(b, 1).resolve();
        for id in [a, b] {
            let object = &runner.state().objects[&id];
            assert_eq!(object.toughness(Reader::Outside), Some(2));
            assert!(object.card_types.core_types.contains(&CoreType::Creature));
        }
        if hostile {
            // CR 400.3: A alone reaches its owner's graveyard despite P1 control.
            // CR 613.1b: layer evaluation starts from base control, not the
            // previous pass's derived controller.
            for (id, controller) in [(a, P1), (b, P0)] {
                let object = runner.state_mut().objects.get_mut(&id).unwrap();
                object.base_controller = Some(controller);
                object.controller = controller;
            }
            engine::game::layers::mark_layers_full(runner.state_mut());
            engine::game::layers::flush_layers(runner.state_mut());
            assert_eq!(runner.state().objects[&a].owner, P0);
            assert_eq!(runner.state().objects[&a].controller, P1);
            assert_eq!(runner.state().objects[&b].owner, P1);
            assert_eq!(runner.state().objects[&b].controller, P0);
        }
        runner.state_mut().priority_player = P0;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P0 };
        let life = runner.state().players[0].life;
        let hand = runner.state().players[0].hand.len();
        let mut events = runner.cast(pyro).resolve().events().to_vec();
        if hostile {
            // CR 616.1 + CR 101.4: B is P0-controlled, so its decision
            // precedes the P1-controlled Giant's even though B is P1-owned.
            for restored in [false, true] {
                if restored {
                    round_trip_staged(&mut runner);
                }
                let WaitingFor::ReplacementChoice {
                    player,
                    kind: ReplacementChoiceKind::Order,
                    candidates,
                    ..
                } = &runner.state().waiting_for
                else {
                    panic!("P0 must choose Factory B's redirect before P1 chooses Giant's");
                };
                assert_eq!(*player, P0);
                assert_eq!(
                    runner
                        .state()
                        .pending_replacement
                        .as_ref()
                        .unwrap()
                        .proposed
                        .affected_object_id(),
                    Some(b)
                );
                assert_eq!(candidates.len(), 2);
                for source in leylines {
                    assert!(candidates
                        .iter()
                        .any(|candidate| candidate.source_id == source));
                }
                for (id, owner, controller) in [(a, P0, P1), (b, P1, P0)] {
                    let object = &runner.state().objects[&id];
                    assert_eq!(object.zone, Zone::Battlefield);
                    assert_eq!(object.owner, owner);
                    assert_eq!(object.controller, controller);
                }
            }
            let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for
            else {
                unreachable!("Factory B's restored choice was checked above");
            };
            let index = candidates
                .iter()
                .position(|candidate| candidate.source_id == leylines[0])
                .unwrap();
            events.extend(
                runner
                    .act(GameAction::ChooseReplacement { index })
                    .unwrap()
                    .events,
            );
        }
        if let WaitingFor::ReplacementDecisionOrder { objects, .. } =
            runner.state().waiting_for.clone()
        {
            assert!(objects.contains(&giant));
            events.extend(
                runner
                    .act(GameAction::SelectCards { cards: vec![giant] })
                    .unwrap()
                    .events,
            );
        }
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = &runner.state().waiting_for
        else {
            panic!("Giant's redirect must pause");
        };
        assert_eq!(*player, P1);
        for id in leylines {
            assert!(candidates.iter().any(|c| c.source_id == id));
        }
        assert_eq!(
            runner
                .state()
                .pending_replacement
                .as_ref()
                .unwrap()
                .proposed
                .affected_object_id(),
            Some(giant)
        );
        round_trip_staged(&mut runner);
        if hostile {
            assert_eq!(runner.state().objects[&a].owner, P0);
            assert_eq!(runner.state().objects[&a].controller, P1);
            assert_eq!(runner.state().objects[&b].owner, P1);
            assert_eq!(runner.state().objects[&b].controller, P0);
        }
        let mut placements = Vec::new();
        let events = resolve_prompts_and_triggers_tracking_placements(
            &mut runner,
            events,
            Some(&mut placements),
        );
        let deaths = if hostile { 1 } else { 2 };
        assert_eq!(runner.state().players[0].life, life + deaths);
        // Pyroclasm left the hand; Gitrog drew exactly one card.
        assert_eq!(runner.state().players[0].hand.len(), hand);
        assert_eq!(
            placements
                .iter()
                .filter(|(_, source, _)| *source == gitrog)
                .count(),
            1
        );
        if hostile {
            let firing = placements
                .iter()
                .find(|(_, source, _)| *source == gitrog)
                .unwrap();
            let GameEvent::ZoneChanged {
                object_id,
                to: Zone::Graveyard,
                ..
            } = firing.2.as_ref().expect("Gitrog's recorded cause")
            else {
                panic!("Gitrog must be caused by A's graveyard arrival");
            };
            assert_eq!(*object_id, a);
        }
        assert_eq!(
            placements
                .iter()
                .filter(|(_, source, _)| *source == frenzy)
                .count(),
            deaths as usize
        );
        assert_eq!(runner.state().objects[&a].zone, Zone::Graveyard);
        assert!(runner.state().players[0].graveyard.contains(&a));
        assert!(!runner.state().players[1].graveyard.contains(&a));
        assert_eq!(
            runner.state().objects[&b].zone,
            if hostile {
                Zone::Exile
            } else {
                Zone::Graveyard
            }
        );
        assert_eq!(runner.state().objects[&giant].zone, Zone::Exile);
        for id in [a, b] {
            let destination = if hostile && id == b {
                Zone::Exile
            } else {
                Zone::Graveyard
            };
            assert_eq!(
                events
                    .iter()
                    .filter(|e| matches!(e, GameEvent::ZoneChanged {
                object_id, from: Some(Zone::Battlefield), to, ..
            } if *object_id == id && *to == destination))
                    .count(),
                1
            );
        }
        for id in leylines.into_iter().chain([gitrog]) {
            assert_eq!(runner.state().objects[&id].zone, Zone::Battlefield);
        }
    }
}
