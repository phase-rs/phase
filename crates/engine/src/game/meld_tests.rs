//! Runtime tests for Meld (CR 701.42 / CR 713.1). Declared from `game/mod.rs`
//! so the resolver (`game/meld.rs`) stays implementation-only.
//!
//! These drive the real resolve pipeline (`perform_meld` against a
//! `GameScenario`-built state) and would FAIL if the meld effect were reverted —
//! they are regression tests, not AST-shape tests. They exercise the building
//! block: exile-both → single melded permanent presenting the result face →
//! leave-split back to front faces → transform prohibition → ETB firing.

use crate::game::object_reads::Reader;
use std::sync::Arc;

use crate::database::CardDatabase;
use crate::game::meld::perform_meld;
use crate::game::scenario::{GameScenario, P0, P1};
use crate::types::ability::{Effect, PtValue, ResolvedAbility};
use crate::types::card::CardFace;
use crate::types::card_type::CoreType;
use crate::types::events::GameEvent;
use crate::types::game_state::WaitingFor;
use crate::types::identifiers::ObjectId;
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

const RESULT_NAME: &str = "Brisela, Voice of Nightmares";

/// Build a result `CardFace` (Brisela, 9/10 Legendary Angel Horror) and seed it
/// into the registry under its lowercase key (the path `walk_effect` →
/// `build_conjure_registry` populates in production).
fn seed_result_face(state: &mut crate::types::game_state::GameState) {
    let mut face = CardFace {
        name: RESULT_NAME.to_string(),
        power: Some(PtValue::Fixed(9)),
        toughness: Some(PtValue::Fixed(10)),
        ..CardFace::default()
    };
    face.card_type.core_types.push(CoreType::Creature);
    let registry = Arc::make_mut(&mut state.card_face_registry);
    registry.insert(RESULT_NAME.to_lowercase(), face);
    seed_meld_pair(
        state,
        "Gisela, the Broken Blade",
        "Bruna, the Fading Light",
        RESULT_NAME,
    );
}

fn seed_meld_pair(
    state: &mut crate::types::game_state::GameState,
    source: &str,
    partner: &str,
    result: &str,
) {
    let key = format!("{}\0{}", source.to_lowercase(), partner.to_lowercase());
    Arc::make_mut(&mut state.meld_pair_registry).insert(
        key,
        crate::types::game_state::MeldPairRecord {
            source: source.to_string(),
            partner: partner.to_string(),
            result: result.to_string(),
        },
    );
}

/// A meld `ResolvedAbility` whose source is `source`, controlled by `controller`,
/// melding with `partner` into Brisela.
fn meld_ability(source: ObjectId, controller: PlayerId, partner: &str) -> ResolvedAbility {
    ResolvedAbility::new(
        Effect::Meld {
            source: "Gisela, the Broken Blade".to_string(),
            partner: partner.to_string(),
            result: RESULT_NAME.to_string(),
            source_filter: crate::types::ability::TargetFilter::SelfRef,
            partner_filter: crate::types::ability::TargetFilter::Any,
            entry: crate::types::ability::PermanentEntryMode::Normal,
        },
        Vec::new(),
        source,
        controller,
    )
}

/// A meld `ResolvedAbility` with an explicit expected source name.
fn meld_ability_from(
    source_id: ObjectId,
    controller: PlayerId,
    source: &str,
    partner: &str,
) -> ResolvedAbility {
    ResolvedAbility::new(
        Effect::Meld {
            source: source.to_string(),
            partner: partner.to_string(),
            result: RESULT_NAME.to_string(),
            source_filter: crate::types::ability::TargetFilter::SelfRef,
            partner_filter: crate::types::ability::TargetFilter::Any,
            entry: crate::types::ability::PermanentEntryMode::Normal,
        },
        Vec::new(),
        source_id,
        controller,
    )
}

/// Two co-owned/controlled meld halves on P0's battlefield, plus a seeded result
/// face. Returns `(state, source_id, partner_id)`.
fn both_halves() -> (crate::types::game_state::GameState, ObjectId, ObjectId) {
    let mut sc = GameScenario::new();
    let source = sc.add_creature(P0, "Gisela, the Broken Blade", 4, 3).id();
    let partner = sc.add_creature(P0, "Bruna, the Fading Light", 5, 4).id();
    seed_result_face(&mut sc.state);
    (sc.state, source, partner)
}

/// CR 701.42a / CR 713.1a: melding exiles both halves and puts a SINGLE melded
/// permanent onto the battlefield presenting the RESULT card's characteristics.
#[test]
fn meld_exiles_both_produces_single_permanent() {
    let (mut state, source, partner) = both_halves();
    let mut events = Vec::new();
    let ability = meld_ability(source, P0, "Bruna, the Fading Light");

    perform_meld(&mut state, &ability, &mut events).unwrap();

    // The survivor (source) is on the battlefield; the partner is no longer an
    // independent battlefield object.
    let survivor = state.objects.get(&source).expect("survivor exists");
    assert_eq!(survivor.zone, Zone::Battlefield);
    assert_eq!(
        survivor.merged_components,
        vec![source, partner],
        "the melded permanent records both halves"
    );
    assert!(
        !state.battlefield.iter().any(|&id| id == partner),
        "the partner half is absorbed into the melded permanent"
    );

    // CR 701.42a / CR 731.2: the partner is absorbed — it is NOT an independent
    // object in the exile list, yet its `zone` reads Battlefield (a component in
    // no zone list, mirroring merge_object_onto). On the pre-fix code the partner
    // was stranded in the exile list with zone == Exile, so all three of these
    // assertions fail without the absorption fix.
    let partner_obj = state.objects.get(&partner).expect("partner exists");
    assert_eq!(
        partner_obj.zone,
        Zone::Battlefield,
        "the absorbed partner's zone is Battlefield (component, not stranded in Exile)"
    );
    assert!(
        !state.exile.iter().any(|&id| id == partner),
        "the absorbed partner is NOT left in the exile zone list"
    );
    assert!(
        !state.battlefield.iter().any(|&id| id == partner),
        "the absorbed partner is a component, not an independent battlefield object"
    );

    // CR 713.1b: the melded permanent presents the RESULT card's characteristics
    // (Brisela 9/10) through the installed layer-1 copy effect.
    assert_eq!(survivor.name, RESULT_NAME);
    assert_eq!(survivor.power(Reader::Outside), Some(9));
    assert_eq!(survivor.toughness(Reader::Outside), Some(10));

    // CR 713.1b / CR 713.8: the survivor's BASE identity is NOT corrupted — it
    // is still its own front face (Gisela), so it returns correctly on leave.
    assert_eq!(survivor.base_name, "Gisela, the Broken Blade");
}

/// CR 713.8 / CR 713.1b: when the melded permanent leaves the battlefield, the
/// two cards return as their OWN FRONT FACES, each to its owner's graveyard.
#[test]
fn leave_split_returns_front_faces() {
    let (mut state, source, partner) = both_halves();
    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    // Destroy the melded permanent (battlefield → graveyard).
    let mut leave_events = Vec::new();
    crate::game::zones::move_to_zone(&mut state, source, Zone::Graveyard, &mut leave_events);

    let survivor = state
        .objects
        .get(&source)
        .expect("survivor object persists");
    assert_eq!(survivor.zone, Zone::Graveyard);
    // CR 713.1b: returns as its own front face, NOT as Brisela.
    assert_eq!(survivor.name, "Gisela, the Broken Blade");
    assert!(
        survivor.merged_components.is_empty(),
        "merge identity cleared on exit"
    );
    assert!(
        survivor.merge_kind.is_none(),
        "meld discriminator cleared on exit"
    );

    // CR 713.8: the partner card returns as its own front face, to its owner.
    let partner_obj = state.objects.get(&partner).expect("partner card returns");
    assert_eq!(partner_obj.zone, Zone::Graveyard);
    assert_eq!(partner_obj.name, "Bruna, the Fading Light");
    assert_eq!(partner_obj.owner, P0);

    // CR 701.42a / CR 731.2: the partner is single-listed in the graveyard and is
    // NOT double-listed in exile. On the pre-fix code the partner was stranded in
    // the exile list at meld time, so after the leave-split it remained in exile
    // AND was added to the graveyard — these two assertions catch that corruption.
    let p0_graveyard = &state
        .players
        .iter()
        .find(|p| p.id == P0)
        .expect("P0 exists")
        .graveyard;
    assert!(
        p0_graveyard.iter().any(|&id| id == partner),
        "the partner is listed in its owner's graveyard exactly once"
    );
    assert!(
        !state.exile.iter().any(|&id| id == partner),
        "the partner is NOT double-listed in exile after the leave-split"
    );
}

/// CR 903.3b: a permanent melded from a commander is that player's commander, also
/// when the commander is the card that was melded into the other. CR 713.8: the two
/// cards it leaves behind are not both one.
#[test]
fn a_melded_permanent_is_the_commander_of_either_half() {
    use crate::game::commander::controls_own_commander;
    for partner_is_commander in [true, false] {
        let (mut state, source, partner) = both_halves();
        let designated = if partner_is_commander {
            partner
        } else {
            source
        };
        state.objects.get_mut(&designated).unwrap().is_commander = true;
        perform_meld(
            &mut state,
            &meld_ability(source, P0, "Bruna, the Fading Light"),
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(state.objects[&source].merged_components.len(), 2);
        assert!(controls_own_commander(&state, P0));

        crate::game::zones::move_to_zone(&mut state, source, Zone::Graveyard, &mut Vec::new());
        for half in [source, partner] {
            assert_eq!(
                state.objects[&half].is_commander_object(),
                half == designated
            );
        }
    }
}

/// CR 701.42c: if the partner is absent (or not co-owned/controlled), the meld is
/// a no-op — the instigator stays on the battlefield, nothing is exiled.
#[test]
fn intervening_if_gates_both_ways() {
    // Partner ABSENT: only the source is on the battlefield.
    let mut sc = GameScenario::new();
    let source = sc.add_creature(P0, "Gisela, the Broken Blade", 4, 3).id();
    seed_result_face(&mut sc.state);
    let mut state = sc.state;
    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    let src = state.objects.get(&source).expect("source persists");
    assert_eq!(src.zone, Zone::Battlefield, "no-op: source stays put");
    assert!(src.merged_components.is_empty(), "no meld occurred");

    // Partner PRESENT but owned by a DIFFERENT player (controlled by P0 but not
    // owned) → still a no-op (CR 701.42b own AND control).
    let (mut state, source, _partner) = both_halves();
    // Re-own the partner to P1 while leaving control with P0.
    let partner2 = state
        .objects
        .iter()
        .find(|(_, o)| o.name == "Bruna, the Fading Light")
        .map(|(id, _)| *id)
        .unwrap();
    state.objects.get_mut(&partner2).unwrap().owner = P1;
    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();
    assert!(
        state
            .objects
            .get(&source)
            .unwrap()
            .merged_components
            .is_empty(),
        "CR 701.42b: a partner you control but don't own can't be melded"
    );
}

/// CR 713.1c: a melded permanent cannot be transformed — the instruction is a
/// silent no-op, and the permanent keeps presenting the result + its merge state.
#[test]
fn meld_permanent_cannot_transform() {
    let (mut state, source, _partner) = both_halves();
    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    // Attempt to transform the melded permanent — silent no-op (CR 713.1c).
    let mut t_events = Vec::new();
    crate::game::transform::transform_permanent(&mut state, source, &mut t_events).unwrap();

    let survivor = state.objects.get(&source).expect("survivor persists");
    assert_eq!(survivor.name, RESULT_NAME, "still presents the result");
    assert_eq!(
        survivor.merged_components,
        vec![source, _partner],
        "merge state intact after the ignored transform"
    );
}

/// CR 603.6a / CR 701.42a: melding emits a battlefield-entry `ZoneChanged` event
/// for the survivor (unlike Mutate, which suppresses ETB per CR 731.2b), so ETB
/// triggers can match the entering melded permanent.
#[test]
fn etb_fires_on_meld() {
    let (mut state, source, _partner) = both_halves();
    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    assert!(
        events.iter().any(|e| matches!(
            e,
            GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == source
        )),
        "the melded permanent's entry emits a battlefield ZoneChanged so ETB can fire"
    );
}

// ---------------------------------------------------------------------------
// Hardening tests (PR #3023): printed-identity legality gate + pipeline entry.
//
// Tests `meld_token_partner_is_noop` and `meld_renamed_non_meld_partner_is_noop`
// are DISCRIMINATING — they FAIL on the pre-fix resolver (the old
// `FilterProp::Named` finder matched the layer-modified `name` and did not gate
// on card-backing, so a token/copy/renamed impostor was melded) and PASS only
// with the `base_name` + `is_represented_by_a_card()` gate. Test
// `meld_entry_consults_enters_with_replacement` is the entry-seam discriminator:
// the raw `move_to_zone` skipped the entry replacement consult, so the survivor
// did not enter tapped; routing through `zone_pipeline::move_object` runs the
// consult (CR 614.1c / CR 614.12a).
// ---------------------------------------------------------------------------

/// CR 701.42a / CR 713.1a (production-shaped): real Gisela + Bruna loaded from
/// the card database meld into a SINGLE Brisela permanent. Drives the real
/// resolver against real parsed card faces (`add_real_card`), seeding the result
/// face the same way production does. SKIPped if `card-data.json` is absent.
#[test]
fn meld_production_shaped_real_cards_single_permanent() {
    use crate::game::scenario_db::GameScenarioDbExt;

    let db = crate::test_support::shared_card_db();

    let mut sc = GameScenario::new();
    let source = sc.add_real_card(P0, "Gisela, the Broken Blade", Zone::Battlefield, db);
    let partner = sc.add_real_card(P0, "Bruna, the Fading Light", Zone::Battlefield, db);
    let mut state = sc.state;
    // `add_real_card` does NOT seed `card_face_registry`; `perform_meld` no-ops
    // without the Brisela result face, so seed it explicitly.
    seed_result_face(&mut state);

    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    let survivor = state.objects.get(&source).expect("survivor exists");
    assert_eq!(survivor.zone, Zone::Battlefield);
    assert_eq!(
        survivor.merged_components,
        vec![source, partner],
        "the melded permanent records both real halves"
    );
    // The partner is absorbed: not an independent battlefield object, not in
    // exile, but its zone reads Battlefield (a component, in no zone list).
    assert!(
        !state.battlefield.iter().any(|&id| id == partner),
        "the partner half is absorbed, not an independent battlefield object"
    );
    assert!(
        !state.exile.iter().any(|&id| id == partner),
        "the partner is not stranded in exile"
    );
    assert_eq!(
        state.objects.get(&partner).expect("partner exists").zone,
        Zone::Battlefield,
        "the absorbed partner's zone is Battlefield"
    );
    // CR 713.1b: presents the result identity; base identity (Gisela front face)
    // is intact for the leave-split.
    assert_eq!(survivor.name, RESULT_NAME);
    assert_eq!(survivor.base_name, "Gisela, the Broken Blade");
}

/// CR 701.42b (CR 111.1): a TOKEN copy named like a meld half is NOT a real meld
/// card and cannot be melded. The live name condition is checked before the
/// exile instruction; physical-card validation happens afterward, so both
/// selected objects remain in exile without becoming a melded permanent.
#[test]
fn meld_token_partner_is_noop() {
    let (mut state, source, partner) = both_halves();
    state.objects.get_mut(&partner).unwrap().is_token = true;
    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    let src = state.objects.get(&source).expect("source persists");
    assert_eq!(src.zone, Zone::Exile);
    assert!(
        src.merged_components.is_empty(),
        "no meld occurred with a token partner"
    );
    assert!(
        state.exile.contains(&source) && state.exile.contains(&partner),
        "CR 701.42: the instruction exiles the selected live referents before physical validation"
    );
}

/// CR 701.42b (CR 707.10): a COPY named like a meld half cannot be melded.
#[test]
fn meld_copy_partner_is_noop() {
    let (mut state, source, partner) = both_halves();
    state.objects.get_mut(&partner).unwrap().is_copy = true;
    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    let src = state.objects.get(&source).expect("source persists");
    assert_eq!(src.zone, Zone::Exile);
    assert!(
        src.merged_components.is_empty(),
        "no meld occurred with a copy partner"
    );
    assert!(
        state.exile.contains(&source) && state.exile.contains(&partner),
        "the selected copy is rejected only after both objects are exiled"
    );
}

/// CR 701.42b: a card-backed NON-MELD permanent renamed (via a continuous effect)
/// to the partner's name is an IMPOSTOR — its PRINTED identity (`base_name`) is
/// not the meld half, so it cannot be melded. DISCRIMINATING: the pre-fix finder
/// matched the layer-modified current `name`, so the impostor WOULD have been
/// melded; matching `base_name` rejects it.
#[test]
fn meld_renamed_non_meld_partner_is_noop() {
    use crate::types::ability::{ContinuousModification, Duration, TargetFilter};
    use crate::types::game_state::TransientContinuousEffect;

    let mut sc = GameScenario::new();
    let source = sc.add_creature(P0, "Gisela, the Broken Blade", 4, 3).id();
    // A vanilla, card-backed creature with its OWN printed identity.
    let impostor = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let mut state = sc.state;
    seed_result_face(&mut state);

    // Install a continuous effect renaming the impostor's current `name` to the
    // partner's name (CR 613 layer 7-equivalent SetName; layer pass overwrites
    // `name` but never `base_name`). `Duration::Permanent` stays live through
    // `flush_layers` (no turn passes in this test).
    let ts = state.next_timestamp();
    state
        .transient_continuous_effects
        .push_back(TransientContinuousEffect {
            id: 1,
            source_id: impostor,
            controller: P0,
            timestamp: ts,
            duration: Duration::Permanent,
            affected: TargetFilter::SelfRef,
            affected_recipient: None,
            fixed_affected_set: None,
            modifications: vec![ContinuousModification::SetName {
                name: "Bruna, the Fading Light".to_string(),
            }],
            condition: None,
            duration_subject: None,
            end_permission: None,
            granting_object: None,
            duration_event_source: None,
            chosen_direction: None,
            source_name: String::new(),
            public_source_name: Default::default(),
            bound_actor: None,
        });
    crate::game::layers::flush_layers(&mut state);

    // Precondition: the impostor presents the partner's NAME but keeps its own
    // printed identity (base_name).
    let imp = state.objects.get(&impostor).expect("impostor exists");
    assert_eq!(
        imp.name, "Bruna, the Fading Light",
        "impostor renamed by effect"
    );
    assert_eq!(imp.base_name, "Grizzly Bears", "printed identity unchanged");

    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    // The live renamed object satisfies the instruction and is exiled; its
    // physical identity then fails the post-exile meld validation.
    let src = state.objects.get(&source).expect("source persists");
    assert_eq!(src.zone, Zone::Exile);
    assert!(
        src.merged_components.is_empty(),
        "no meld occurred against a renamed impostor"
    );
    let imp = state.objects.get(&impostor).expect("impostor persists");
    assert_eq!(
        imp.zone,
        Zone::Exile,
        "the live named referent is exiled before its physical identity is checked"
    );
    assert!(
        state.exile.contains(&source) && state.exile.contains(&impostor),
        "both selected objects remain exiled when they cannot physically meld"
    );
}

/// CR 701.42b: a card-backed NON-MELD source cannot be used as the meld
/// instigator. The resolver must check the source's printed identity too, not
/// only the partner's identity.
#[test]
fn meld_non_meld_source_is_noop() {
    let mut sc = GameScenario::new();
    let source = sc.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let partner = sc.add_creature(P0, "Bruna, the Fading Light", 5, 4).id();
    seed_result_face(&mut sc.state);
    let mut state = sc.state;

    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability_from(
            source,
            P0,
            "Gisela, the Broken Blade",
            "Bruna, the Fading Light",
        ),
        &mut events,
    )
    .unwrap();

    let src = state.objects.get(&source).expect("source persists");
    assert_eq!(src.zone, Zone::Exile);
    assert!(
        src.merged_components.is_empty(),
        "no meld occurred with a non-meld source"
    );
    assert_eq!(
        state.objects.get(&partner).expect("partner persists").zone,
        Zone::Exile,
        "the live partner is exiled before the source's physical identity fails validation"
    );
    assert!(
        state.exile.contains(&source) && state.exile.contains(&partner),
        "both selected objects remain exiled after physical validation fails"
    );
}

fn install_exile_redirect(
    state: &mut crate::types::game_state::GameState,
    name: Option<&str>,
    destination: Zone,
    optional: bool,
) {
    use crate::game::zones::create_object;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, FilterProp, ReplacementDefinition, ReplacementMode,
        TargetFilter, TypedFilter,
    };
    use crate::types::identifiers::CardId;
    use crate::types::replacements::ReplacementEvent;

    let redirector = create_object(
        state,
        CardId(state.next_object_id),
        P1,
        format!("Exile Redirector to {destination:?}"),
        Zone::Battlefield,
    );
    let target = name.map_or(TargetFilter::Any, |name| {
        TargetFilter::Typed(TypedFilter {
            type_filters: Vec::new(),
            controller: None,
            properties: vec![FilterProp::Named {
                name: name.to_string(),
            }],
        })
    });
    let mut redirect = ReplacementDefinition::new(ReplacementEvent::Moved)
        .valid_card(target)
        .destination_zone(Zone::Exile)
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            Effect::ChangeZone {
                actor: crate::types::ability::LibraryInstructionActor::Controller,
                library_shuffle: Default::default(),
                destination,
                origin: None,
                target: TargetFilter::SelfRef,
                owner_library: false,
                enter_transformed: false,
                enters_under: None,
                enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                enters_attacking: false,
                up_to: false,
                enter_with_counters: vec![],
                conditional_enter_with_counters: vec![],
                face_down_profile: None,
                enters_modified_if: None,
            },
        ));
    if optional {
        redirect = redirect.mode(ReplacementMode::Optional { decline: None });
    }
    state
        .objects
        .get_mut(&redirector)
        .unwrap()
        .replacement_definitions
        .push(redirect);
}

fn assert_redirected_exile_pair_melds(redirects: &[(&str, Zone)]) {
    let (mut state, source, partner) = both_halves();
    for (name, destination) in redirects {
        install_exile_redirect(&mut state, Some(name), *destination, false);
    }

    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    assert_eq!(state.objects[&source].zone, Zone::Battlefield);
    assert_eq!(state.objects[&source].name, RESULT_NAME);
    assert_eq!(
        state.objects[&source].merged_components,
        vec![source, partner]
    );
    // CR 701.42a: the absorbed partner is part of the melded permanent, so it
    // must not linger in whichever zone list the redirected exile left it in.
    assert_eq!(state.objects[&partner].zone, Zone::Battlefield);
    assert!(!state.battlefield.contains(&partner));
    assert!(!state.exile.contains(&partner));
    assert!(!state.command_zone.contains(&partner));
    assert!(state.players.iter().all(|player| {
        !player.graveyard.contains(&partner)
            && !player.hand.contains(&partner)
            && !player.library.contains(&partner)
    }));
    for (name, destination) in redirects {
        if *destination == Zone::Battlefield {
            assert!(!events.iter().any(|event| matches!(
                event,
                GameEvent::ZoneChanged { object_id, to: Zone::Exile, .. }
                    if state.objects[object_id].base_name.eq_ignore_ascii_case(name)
            )));
        } else {
            assert!(events.iter().any(|event| matches!(
                event,
                GameEvent::ZoneChanged { object_id, to, .. }
                    if state.objects[object_id].base_name.eq_ignore_ascii_case(name)
                        && *to == *destination
            )));
        }
    }
}

/// CR 400.7j + CR 701.42b: replacing the first exile attempt with the card
/// remaining on the battlefield does not lose the tracked physical referent.
#[test]
fn meld_first_exile_prevented_by_battlefield_redirect_still_melds() {
    assert_redirected_exile_pair_melds(&[("Gisela, the Broken Blade", Zone::Battlefield)]);
}

/// CR 400.2 + CR 400.7j + CR 701.42b: redirecting the second selected card's
/// exile move to another public zone still leaves that physical card findable.
#[test]
fn meld_second_exile_redirected_to_graveyard_still_melds() {
    assert_redirected_exile_pair_melds(&[("Bruna, the Fading Light", Zone::Graveyard)]);
}

/// CR 400.2 + CR 400.7j + CR 701.42b: independent redirects of both exile
/// attempts to public zones still allow exactly those two tracked cards to meld.
#[test]
fn meld_both_exiles_redirected_to_public_zones_still_melds() {
    assert_redirected_exile_pair_melds(&[
        ("Gisela, the Broken Blade", Zone::Graveyard),
        ("Bruna, the Fading Light", Zone::Command),
    ]);
}

/// CR 400.2 + CR 400.7j + CR 701.42c: a redirect into a hidden zone makes that
/// card unavailable to the later meld instruction, so both selected cards stay
/// in the zones produced by the exile instruction.
#[test]
fn meld_hidden_zone_redirect_is_not_findable_and_preserves_current_zones() {
    let (mut state, source, partner) = both_halves();
    install_exile_redirect(
        &mut state,
        Some("Gisela, the Broken Blade"),
        Zone::Hand,
        false,
    );

    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    assert_eq!(state.objects[&source].zone, Zone::Hand);
    assert_eq!(state.objects[&partner].zone, Zone::Exile);
    assert!(state.objects[&source].merged_components.is_empty());
    assert!(state.exile.contains(&partner));
}

/// CR 616.1 + CR 400.7j + CR 701.42b: when each exile attempt independently
/// pauses for an optional public-zone redirect, the parked simultaneous batch
/// preserves the selected IDs and runs physical-pair validation only after the
/// second pause resolves.
#[test]
fn meld_exile_batch_survives_repeated_replacement_pauses() {
    use crate::game::engine::apply_as_current;
    use crate::types::actions::GameAction;

    let (mut state, source, partner) = both_halves();
    install_exile_redirect(&mut state, None, Zone::Graveyard, true);

    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();
    assert!(matches!(
        state.waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert_eq!(state.objects[&source].zone, Zone::Battlefield);
    assert_eq!(state.objects[&partner].zone, Zone::Battlefield);

    apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
        .expect("accept the first exile redirect");
    assert!(matches!(
        state.waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert_eq!(state.objects[&source].zone, Zone::Graveyard);
    assert_eq!(state.objects[&partner].zone, Zone::Battlefield);

    let result = apply_as_current(&mut state, GameAction::ChooseReplacement { index: 0 })
        .expect("accept the second exile redirect");
    assert_eq!(state.objects[&source].zone, Zone::Battlefield);
    assert_eq!(state.objects[&source].name, RESULT_NAME);
    assert_eq!(
        state.objects[&source].merged_components,
        vec![source, partner]
    );
    assert_eq!(
        events
            .iter()
            .chain(result.events.iter())
            .filter(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: crate::types::ability::EffectKind::Meld,
                    ..
                }
            ))
            .count(),
        1,
        "the twice-paused exile batch must complete the meld exactly once"
    );
}

/// CR 614.1c / CR 614.12a: the survivor's exile→battlefield entry is routed
/// through the zone-change pipeline using the result card's projected
/// characteristics, so its intrinsic enters-tapped replacement is consulted.
/// DISCRIMINATING: the pre-fix raw
/// `move_to_zone` skipped the entry consult, so the survivor would NOT enter
/// tapped; the pipeline runs the consult.
#[test]
fn meld_entry_consults_enters_with_replacement() {
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, Effect as AbilEffect, EffectScope, ReplacementDefinition,
        TapStateChange, TargetFilter,
    };
    use crate::types::replacements::ReplacementEvent;

    let (mut state, source, _partner) = both_halves();

    // A self-scoped "enters tapped" replacement on the result face (CR 614.1c /
    // CR 614.12a): the replacement's execute is the canonical SelfRef single
    // `SetTapState { Tap }` that `event_modifiers_for_ability` reads as the
    // enters-tapped modifier (CR 701.26a). Its exile→battlefield entry is the
    // ChangeZone event the consult must replace.
    let enters_tapped = ReplacementDefinition::new(ReplacementEvent::Moved)
        .valid_card(TargetFilter::SelfRef)
        .destination_zone(Zone::Battlefield)
        .execute(AbilityDefinition::new(
            AbilityKind::Spell,
            AbilEffect::SetTapState {
                target: TargetFilter::SelfRef,
                scope: EffectScope::Single,
                state: TapStateChange::Tap,
            },
        ))
        .description("This permanent enters the battlefield tapped.".to_string());
    let result_face = Arc::make_mut(&mut state.card_face_registry)
        .get_mut(&RESULT_NAME.to_lowercase())
        .expect("seeded result face");
    result_face.replacements.push(enters_tapped);

    // Precondition: the survivor is currently untapped.
    assert!(
        !state.objects.get(&source).unwrap().tapped,
        "precondition: survivor untapped before meld"
    );

    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    let survivor = state.objects.get(&source).expect("survivor persists");
    assert_eq!(survivor.zone, Zone::Battlefield);
    assert!(
        survivor.tapped,
        "the entry consult ran: the survivor entered tapped (raw move_to_zone would skip it)"
    );
    assert_eq!(
        survivor.merged_components,
        vec![source, _partner],
        "the meld still produced the merged permanent through the pipeline entry"
    );
}

/// Drive a melded permanent to Hand while both physical components are
/// commanders, then make the requested independent CR 903.9b decisions for
/// the source and partner components.
fn run_redirected_meld_commander_choices(source_accepts: bool) {
    use std::collections::HashSet;

    use crate::game::effects::resolve_ability_chain;
    use crate::game::scenario::GameRunner;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, BounceSelection, Effect as AbilEffect, TargetFilter,
        TargetRef, TriggerDefinition,
    };
    use crate::types::actions::GameAction;
    use crate::types::triggers::TriggerMode;

    let mut sc = GameScenario::new();
    let source = sc.add_creature(P0, "Gisela, the Broken Blade", 4, 3).id();
    let partner = sc.add_creature(P0, "Bruna, the Fading Light", 5, 4).id();
    let hand_arrival_observer = sc
        .add_creature(P0, "Meld Hand Arrival Witness", 0, 0)
        .as_enchantment()
        .with_trigger_definition(
            TriggerDefinition::new(TriggerMode::ChangesZoneAll)
                .destination(Zone::Hand)
                .trigger_zones(vec![Zone::Battlefield])
                .execute(AbilityDefinition::new(AbilityKind::Spell, AbilEffect::NoOp)),
        )
        .id();
    seed_result_face(&mut sc.state);
    sc.state.format_config.command_zone = true;
    sc.state.objects.get_mut(&source).unwrap().is_commander = true;
    sc.state.objects.get_mut(&partner).unwrap().is_commander = true;

    let mut meld_events = Vec::new();
    perform_meld(
        &mut sc.state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut meld_events,
    )
    .unwrap();

    assert_eq!(
        meld_events
            .iter()
            .filter(|event| matches!(
                event,
                GameEvent::EffectResolved {
                    kind: crate::types::ability::EffectKind::Meld,
                    ..
                }
            ))
            .count(),
        1,
        "the meld finishes exactly once before its later component deliveries"
    );

    let mut runner = GameRunner::from_state(sc.state);
    let bounce = ResolvedAbility::new(
        AbilEffect::Bounce {
            target: TargetFilter::Any,
            destination: None,
            selection: BounceSelection::Targeted,
        },
        vec![TargetRef::Object(source)],
        hand_arrival_observer,
        P0,
    );
    resolve_ability_chain(runner.state_mut(), &bounce, &mut meld_events, 0)
        .expect("the merged commander components reach CR 903.9b choices");

    // CR 903.9b + CR 903.9c: each commander component independently chooses
    // Command or its normal Hand destination. Choice order is engine-defined,
    // so decide by component identity while proving the raw split bypass cannot
    // silently omit either prompt.
    let mut prompted = HashSet::new();
    let mut choice_events = Vec::new();
    for _ in 0..2 {
        let WaitingFor::ReplacementChoice {
            candidate_count,
            candidates,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected one CR 903.9b prompt per meld component; a raw split bypassed the pipeline: {:?}",
                runner.state().waiting_for
            );
        };
        assert_eq!(*candidate_count, 2);
        let commander_id = candidates
            .first()
            .map(|candidate| candidate.source_id)
            .expect("the CR 903.9b accept candidate identifies its commander component");
        assert_eq!(
            candidates
                .iter()
                .map(|candidate| candidate.source_id)
                .collect::<Vec<_>>(),
            vec![commander_id, commander_id],
            "CR 903.9b owns its ordinary accept/decline replacement prompt"
        );
        assert!(
            prompted.insert(commander_id),
            "a meld component must not receive the commander choice twice"
        );
        let accept = if commander_id == source {
            source_accepts
        } else {
            assert_eq!(commander_id, partner);
            !source_accepts
        };
        let result = runner
            .act(GameAction::ChooseReplacement {
                index: usize::from(!accept),
            })
            .expect("commander replacement decision resolves");
        choice_events.extend(result.events);
    }

    assert_eq!(prompted, HashSet::from([source, partner]));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(
        !choice_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Hand,
                ..
            } if *object_id == if source_accepts { source } else { partner }
        )),
        "an accepted CR 903.9b component must never produce a Hand-arrival event"
    );
    assert!(choice_events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged {
            object_id,
            to: Zone::Hand,
            ..
        } if *object_id == if source_accepts { partner } else { source }
    )));

    let expected_source_zone = if source_accepts {
        Zone::Command
    } else {
        Zone::Hand
    };
    let expected_partner_zone = if source_accepts {
        Zone::Hand
    } else {
        Zone::Command
    };
    assert_eq!(runner.state().objects[&source].zone, expected_source_zone);
    assert_eq!(runner.state().objects[&partner].zone, expected_partner_zone);
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| entry.source_id == hand_arrival_observer)
            .count(),
        1,
        "the Hand-arrival observer sees only the component that declined CR 903.9b"
    );
}

#[test]
fn redirected_meld_source_commander_accepts_partner_declines() {
    run_redirected_meld_commander_choices(true);
}

#[test]
fn redirected_meld_source_commander_declines_partner_accepts() {
    run_redirected_meld_commander_choices(false);
}

/// CR 903.9b-c: a commander component redirected from a merged permanent's
/// Library destination reaches Command before either the Library-arrival event
/// or its shuffle/observer tails. The noncommander component's independent
/// Library→graveyard replacement proves this is the component batch, not a
/// commander-only shortcut.
#[test]
fn merged_commander_library_component_replacement_skips_arrival_shuffle_and_observer() {
    use crate::game::effects::resolve_ability_chain;
    use crate::game::scenario::GameRunner;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, BounceSelection, Effect as AbilEffect, FilterProp,
        ReplacementDefinition, TargetFilter, TargetRef, TriggerDefinition, TypedFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::events::PlayerActionKind;
    use crate::types::replacements::ReplacementEvent;
    use crate::types::triggers::TriggerMode;

    let mut sc = GameScenario::new();
    let source = sc.add_creature(P0, "Gisela, the Broken Blade", 4, 3).id();
    let partner = sc.add_creature(P0, "Bruna, the Fading Light", 5, 4).id();
    let observer = sc
        .add_creature(P0, "Wan Shi Tong Component Witness", 0, 0)
        .as_enchantment()
        .with_trigger_definition(
            TriggerDefinition::new(TriggerMode::ChangesZoneAll)
                .destination(Zone::Library)
                .trigger_zones(vec![Zone::Battlefield])
                .execute(AbilityDefinition::new(AbilityKind::Spell, AbilEffect::NoOp)),
        )
        .id();
    seed_result_face(&mut sc.state);
    sc.state.format_config.command_zone = true;
    sc.state.objects.get_mut(&source).unwrap().is_commander = true;

    // A component-specific card replacement has no opportunity against the
    // merged object's result-face characteristics, but must apply to Bruna's
    // own routed component. This leaves no genuine Library arrival to mask the
    // commander's CR 903.9b replacement observability.
    sc.state
        .objects
        .get_mut(&observer)
        .unwrap()
        .replacement_definitions
        .push(
            ReplacementDefinition::new(ReplacementEvent::Moved)
                .valid_card(TargetFilter::Typed(TypedFilter::default().properties(vec![
                    FilterProp::Named {
                        name: "Bruna, the Fading Light".to_string(),
                    },
                ])))
                .destination_zone(Zone::Library)
                .execute(AbilityDefinition::new(
                    AbilityKind::Spell,
                    AbilEffect::ChangeZone {
                        actor: crate::types::ability::LibraryInstructionActor::Controller,
                        library_shuffle: Default::default(),
                        destination: Zone::Graveyard,
                        origin: None,
                        target: TargetFilter::SelfRef,
                        owner_library: false,
                        enter_transformed: false,
                        enters_under: None,
                        enter_tapped: crate::types::zones::EtbTapState::Unspecified,
                        enters_attacking: false,
                        up_to: false,
                        enter_with_counters: vec![],
                        conditional_enter_with_counters: vec![],
                        face_down_profile: None,
                        enters_modified_if: None,
                    },
                ))
                .description(
                    "If Bruna would be put into a library, put it into its owner's graveyard instead."
                        .to_string(),
                ),
        );

    let mut events = Vec::new();
    perform_meld(
        &mut sc.state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    let mut runner = GameRunner::from_state(sc.state);
    let bounce_to_library = ResolvedAbility::new(
        AbilEffect::Bounce {
            target: TargetFilter::Any,
            destination: Some(Zone::Library),
            selection: BounceSelection::Targeted,
        },
        vec![TargetRef::Object(source)],
        observer,
        P0,
    );
    resolve_ability_chain(runner.state_mut(), &bounce_to_library, &mut events, 0)
        .expect("the commander component reaches its CR 903.9b choice");

    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!(
            "expected the merged commander component's Library replacement choice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(
        candidates.first().map(|candidate| candidate.source_id),
        Some(source)
    );
    let accepted = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("accepting the component's command-zone replacement is valid");

    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&source].zone, Zone::Command);
    assert_eq!(runner.state().objects[&partner].zone, Zone::Graveyard);
    assert!(
        !accepted.events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Library,
                ..
            } if *object_id == source || *object_id == partner
        )),
        "accepting CR 903.9b and the partner redirect leave no Library arrival"
    );
    assert!(
        !accepted.events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::ShuffledLibrary,
                ..
            }
        )),
        "without a Library arrival, the delivery tail cannot shuffle"
    );
    assert!(
        !runner
            .state()
            .stack
            .iter()
            .any(|entry| entry.source_id == observer),
        "a Wan Shi Tong-shaped observer cannot trigger without a Library arrival"
    );
}

/// CR 614.12 + CR 701.42: while an as-enters replacement choice is pending,
/// the meld result exists only as a private liminal projection. Both physical
/// cards remain unchanged public exile objects until the entry commits.
#[test]
fn meld_replacement_pause_keeps_result_projection_detached() {
    use crate::types::ability::{ReplacementDefinition, ReplacementMode, TargetFilter};
    use crate::types::replacements::ReplacementEvent;

    let (mut state, source, partner) = both_halves();
    let optional_entry = ReplacementDefinition::new(ReplacementEvent::Moved)
        .mode(ReplacementMode::Optional { decline: None })
        .valid_card(TargetFilter::SelfRef)
        .destination_zone(Zone::Battlefield)
        .description("You may apply this result entry replacement.".to_string());
    Arc::make_mut(&mut state.card_face_registry)
        .get_mut(&RESULT_NAME.to_lowercase())
        .expect("seeded result face")
        .replacements
        .push(optional_entry);

    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    assert!(matches!(
        state.waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert_eq!(state.objects[&source].zone, Zone::Exile);
    assert_eq!(state.objects[&partner].zone, Zone::Exile);
    assert_eq!(state.objects[&source].name, "Gisela, the Broken Blade");
    assert_eq!(state.objects[&partner].name, "Bruna, the Fading Light");
    assert_eq!(
        state.liminal_entries[&source].object.projected().name,
        RESULT_NAME,
        "replacement matching sees the detached result projection"
    );

    let public = crate::game::visibility::filter_state_for_viewer(&state, P0);
    assert!(public.liminal_entries.is_empty());
    assert_eq!(public.objects[&source].name, "Gisela, the Broken Blade");
    assert_eq!(public.objects[&partner].name, "Bruna, the Fading Light");
}

/// CR 306.5b + CR 614.12 + CR 701.42: a planeswalker meld result seeds its
/// intrinsic loyalty counters from the projected result face, not the exiled
/// source component's creature face.
#[test]
fn meld_result_seeds_intrinsic_loyalty_counters() {
    use crate::types::counter::CounterType;

    const SOURCE: &str = "Urza, Lord Protector";
    const PARTNER: &str = "The Mightstone and Weakstone";
    const RESULT: &str = "Urza, Planeswalker";

    let mut sc = GameScenario::new();
    let source = sc.add_creature(P0, SOURCE, 2, 4).id();
    let partner = sc.add_creature(P0, PARTNER, 0, 0).as_artifact().id();
    let mut result_face = CardFace {
        name: RESULT.to_string(),
        loyalty: Some("7".to_string()),
        ..CardFace::default()
    };
    result_face
        .card_type
        .core_types
        .push(CoreType::Planeswalker);
    Arc::make_mut(&mut sc.state.card_face_registry).insert(RESULT.to_lowercase(), result_face);
    seed_meld_pair(&mut sc.state, SOURCE, PARTNER, RESULT);
    let ability = ResolvedAbility::new(
        Effect::Meld {
            source: SOURCE.to_string(),
            partner: PARTNER.to_string(),
            result: RESULT.to_string(),
            source_filter: crate::types::ability::TargetFilter::SelfRef,
            partner_filter: crate::types::ability::TargetFilter::Any,
            entry: crate::types::ability::PermanentEntryMode::Normal,
        },
        Vec::new(),
        source,
        P0,
    );

    let mut events = Vec::new();
    perform_meld(&mut sc.state, &ability, &mut events).unwrap();

    let result = &sc.state.objects[&source];
    assert_eq!(result.zone, Zone::Battlefield);
    assert_eq!(result.name, RESULT);
    assert_eq!(
        result.counters(Reader::Outside).get(&CounterType::Loyalty),
        Some(&7)
    );
    assert_eq!(result.loyalty(Reader::Outside), Some(7));
    assert_eq!(result.merged_components, vec![source, partner]);
}

/// CR 608.2c + CR 701.42a: Hanweir and Urza's production activated ability
/// definitions retain their inline own/control condition through the ordinary
/// resolved-ability chain and meld the two qualifying physical cards.
#[test]
fn production_activated_inline_gates_resolve_hanweir_and_urza() {
    use crate::game::ability_utils::build_resolved_from_def;
    use crate::game::effects::resolve_ability_chain;

    const HANWEIR_TEXT: &str = "{T}: Add {R}.\n\
        {3}{R}{R}, {T}: If you both own and control this land and a creature named Hanweir \
        Garrison, exile them, then meld them into Hanweir, the Writhing Township. Activate only \
        as a sorcery.";
    const URZA_TEXT: &str = "Artifact, instant, and sorcery spells you cast cost {1} less to \
        cast.\n{7}: If you both own and control Urza, Lord Protector and an artifact named The \
        Mightstone and Weakstone, exile them, then meld them into Urza, Planeswalker. Activate \
        only as a sorcery.";

    fn contains_meld(def: &crate::types::ability::AbilityDefinition) -> bool {
        matches!(def.effect.as_ref(), Effect::Meld { .. })
            || def.sub_ability.as_deref().is_some_and(contains_meld)
            || def.else_ability.as_deref().is_some_and(contains_meld)
            || def.mode_abilities.iter().any(contains_meld)
    }

    fn activated_meld(
        state: &crate::types::game_state::GameState,
        source: ObjectId,
    ) -> crate::types::ability::AbilityDefinition {
        state.objects[&source]
            .abilities
            .iter()
            .find(|ability| contains_meld(ability))
            .cloned()
            .expect("production Oracle text exposes an activated Meld ability")
    }

    {
        const SOURCE: &str = "Hanweir Battlements";
        const PARTNER: &str = "Hanweir Garrison";
        const RESULT: &str = "Hanweir, the Writhing Township";

        let mut sc = GameScenario::new();
        let source = sc.add_land_from_oracle(P0, SOURCE, HANWEIR_TEXT).id();
        let partner = sc.add_creature(P0, PARTNER, 2, 3).id();
        let mut result_face = CardFace {
            name: RESULT.to_string(),
            power: Some(PtValue::Fixed(7)),
            toughness: Some(PtValue::Fixed(4)),
            ..CardFace::default()
        };
        result_face.card_type.core_types.push(CoreType::Creature);
        Arc::make_mut(&mut sc.state.card_face_registry).insert(RESULT.to_lowercase(), result_face);
        seed_meld_pair(&mut sc.state, SOURCE, PARTNER, RESULT);

        let ability = activated_meld(&sc.state, source);
        let resolved = build_resolved_from_def(&ability, source, P0);
        let mut events = Vec::new();
        resolve_ability_chain(&mut sc.state, &resolved, &mut events, 0)
            .expect("Hanweir's activated Meld ability resolves");

        let survivor = &sc.state.objects[&source];
        assert_eq!(survivor.name, RESULT);
        assert_eq!(survivor.merged_components, vec![source, partner]);
    }

    {
        const SOURCE: &str = "Urza, Lord Protector";
        const PARTNER: &str = "The Mightstone and Weakstone";
        const RESULT: &str = "Urza, Planeswalker";

        let mut sc = GameScenario::new();
        let source = sc
            .add_creature_from_oracle(P0, SOURCE, 2, 4, URZA_TEXT)
            .id();
        let partner = sc.add_creature(P0, PARTNER, 0, 0).as_artifact().id();
        let mut result_face = CardFace {
            name: RESULT.to_string(),
            loyalty: Some("7".to_string()),
            ..CardFace::default()
        };
        result_face
            .card_type
            .core_types
            .push(CoreType::Planeswalker);
        Arc::make_mut(&mut sc.state.card_face_registry).insert(RESULT.to_lowercase(), result_face);
        seed_meld_pair(&mut sc.state, SOURCE, PARTNER, RESULT);

        let ability = activated_meld(&sc.state, source);
        let resolved = build_resolved_from_def(&ability, source, P0);
        let mut events = Vec::new();
        resolve_ability_chain(&mut sc.state, &resolved, &mut events, 0)
            .expect("Urza's activated Meld ability resolves");

        let survivor = &sc.state.objects[&source];
        assert_eq!(survivor.name, RESULT);
        assert_eq!(survivor.merged_components, vec![source, partner]);
    }
}

/// CR 201.2a + CR 201.5c: end-to-end proof that the FIX-3 self-ref mask makes a
/// shared-token meld RESULT resolvable at runtime. Drives the real parser
/// (`parse_oracle_text`) → resolver (`perform_meld`) seam for Titania, whose
/// result "Titania, Gaea Incarnate" shares its pre-comma legendary token with the
/// instigator. The registry is seeded under the TRUE result key; the ResolvedAbility
/// carries the string the parser actually emitted. Reverting the mask makes the
/// parser emit "~, Gaea Incarnate", which (a) trips the string assertion and (b)
/// misses the seeded face so `perform_meld` is a silent no-op — the merge
/// assertions then fail. This is the "green-but-dead" guard the mask exists for.
#[test]
fn parsed_meld_result_name_resolves_through_registry() {
    const TITANIA: &str = "Reach\nWhenever one or more land cards are put into your graveyard \
         from anywhere, you gain 2 life.\nAt the beginning of your upkeep, if there are four or \
         more land cards in your graveyard and you both own and control Titania, Voice of Gaea \
         and a land named Argoth, Sanctum of Nature, exile them, then meld them into Titania, \
         Gaea Incarnate.";
    const RESULT: &str = "Titania, Gaea Incarnate";

    // Extract the meld RESULT string the production parser emits.
    fn find_meld(
        def: &crate::types::ability::AbilityDefinition,
    ) -> Option<(String, String, String)> {
        if let Effect::Meld {
            source,
            partner,
            result,
            ..
        } = def.effect.as_ref()
        {
            return Some((source.clone(), partner.clone(), result.clone()));
        }
        def.sub_ability
            .as_deref()
            .and_then(find_meld)
            .or_else(|| def.else_ability.as_deref().and_then(find_meld))
            .or_else(|| def.mode_abilities.iter().find_map(find_meld))
    }
    let parsed = crate::parser::oracle::parse_oracle_text(
        TITANIA,
        "Titania, Voice of Gaea",
        &[],
        &["Creature".to_string()],
        &[],
    );
    let (src_name, partner_name, result_name) = parsed
        .triggers
        .iter()
        .filter_map(|t| t.execute.as_deref())
        .find_map(find_meld)
        .expect("Titania lowers to an Effect::Meld");
    assert_eq!(
        result_name, RESULT,
        "mask keeps the shared-token result verbatim"
    );

    // Battlefield: both co-owned/controlled halves under P0.
    let mut sc = GameScenario::new();
    let source = sc.add_creature(P0, &src_name, 3, 4).id();
    let partner = sc.add_creature(P0, &partner_name, 1, 1).id();
    // Seed the registry under the TRUE result-card key (what card-data registers),
    // NOT under the parsed string — so a corrupted "~, …" cannot coincidentally hit.
    let mut face = CardFace {
        name: RESULT.to_string(),
        power: Some(PtValue::Fixed(0)),
        toughness: Some(PtValue::Fixed(0)),
        ..CardFace::default()
    };
    face.card_type.core_types.push(CoreType::Creature);
    Arc::make_mut(&mut sc.state.card_face_registry).insert(RESULT.to_lowercase(), face);
    seed_meld_pair(&mut sc.state, &src_name, &partner_name, RESULT);
    let mut state = sc.state;

    let ability = ResolvedAbility::new(
        Effect::Meld {
            source: src_name,
            partner: partner_name,
            result: result_name,
            source_filter: crate::types::ability::TargetFilter::SelfRef,
            partner_filter: crate::types::ability::TargetFilter::Any,
            entry: crate::types::ability::PermanentEntryMode::Normal,
        },
        Vec::new(),
        source,
        P0,
    );
    let mut events = Vec::new();
    perform_meld(&mut state, &ability, &mut events).unwrap();

    let survivor = state.objects.get(&source).expect("survivor persists");
    assert_eq!(
        survivor.merged_components,
        vec![source, partner],
        "the parser's result string resolved into a melded permanent"
    );
    assert_eq!(
        survivor.name, RESULT,
        "survivor presents Titania, Gaea Incarnate"
    );
}

/// CR 118.12 + CR 608.2c (end-to-end): Vanille's meld trigger lowers to an
/// OPTIONAL `PayCost {3}{B}{G}` whose `Effect::Meld` sub-ability is gated on
/// `OptionalEffectPerformed`. Drives the FULL production seam — parse the real
/// Oracle text, build the trigger's execute, resolve it through
/// `resolve_ability_chain` (depth 0, exactly as the engine resolves a stack
/// trigger), then submit the real `GameAction::DecideOptionalEffect` through
/// `GameRunner::act` — for BOTH branches:
///
///   * accept  ⇒ the {3}{B}{G} pay is performed, so the gated meld fires: Vanille
///     + Fang meld into Ragnarok, and the pool is drained.
///   * decline ⇒ the pay is NOT performed, so `OptionalEffectPerformed` is false
///     and the meld does NOT fire (CR 118.12: declining a resolution cost must not
///     perform the gated effect). Both halves remain; no mana is spent.
///
/// Revert discriminators: reverting the `parse_meld_gate` / per-clause dispatch
/// (Meld → Unimplemented) makes the ACCEPT branch fail to meld; reverting the
/// `OptionalEffectPerformed` sub-gate makes the DECLINE branch meld anyway,
/// failing the decline assertions. Non-vacuity: each branch first asserts the
/// `OptionalEffectChoice` pay prompt is actually reached before the decision.
#[test]
fn vanille_optional_pay_gates_meld_accept_vs_decline() {
    use crate::game::ability_utils::build_resolved_from_def;
    use crate::game::effects::resolve_ability_chain;
    use crate::game::scenario::GameRunner;
    use crate::parser::oracle::parse_oracle_text;
    use crate::types::ability::AbilityDefinition;
    use crate::types::actions::GameAction;
    use crate::types::game_state::WaitingFor;
    use crate::types::mana::{ManaType, ManaUnit};

    // Verbatim Scryfall Oracle text (checked 2026-07 via api.scryfall.com).
    const VANILLE: &str = "When Vanille enters, mill two cards, then return a permanent card \
         from your graveyard to your hand.\nAt the beginning of your first main phase, if you \
         both own and control Vanille and a creature named Fang, Fearless l'Cie, you may pay \
         {3}{B}{G}. If you do, exile them, then meld them into Ragnarok, Divine Deliverance.";
    const RESULT: &str = "Ragnarok, Divine Deliverance";

    // The meld-bearing trigger's execute: a `PayCost` with a `Meld` sub-ability.
    fn vanille_meld_execute() -> AbilityDefinition {
        let parsed = parse_oracle_text(
            VANILLE,
            "Vanille, Cheerful l'Cie",
            &[],
            &["Legendary".to_string(), "Creature".to_string()],
            &[],
        );
        parsed
            .triggers
            .into_iter()
            .find_map(|t| {
                let execute = t.execute?;
                let is_meld_pay = matches!(execute.effect.as_ref(), Effect::PayCost { .. })
                    && execute
                        .sub_ability
                        .as_ref()
                        .is_some_and(|s| matches!(s.effect.as_ref(), Effect::Meld { .. }));
                is_meld_pay.then_some(*execute)
            })
            .expect("Vanille has a PayCost→Meld trigger")
    }

    // Both halves co-owned/controlled by P0, Ragnarok result face seeded, and
    // exactly {3}{B}{G} (one Black, one Green, three generic) in P0's pool.
    fn setup() -> (GameRunner, ObjectId, ObjectId) {
        let mut sc = GameScenario::new();
        let vanille = sc.add_creature(P0, "Vanille, Cheerful l'Cie", 3, 3).id();
        let fang = sc.add_creature(P0, "Fang, Fearless l'Cie", 4, 4).id();
        // Non-zero P/T: `GameRunner::act` runs SBAs after the meld resolves, so a
        // 0/0 result face would be destroyed (CR 704.5f) and split back before the
        // assertions. Ragnarok is 8/8; any positive P/T keeps the melded permanent
        // alive so the accept-branch merge is observable.
        let mut face = CardFace {
            name: RESULT.to_string(),
            power: Some(PtValue::Fixed(8)),
            toughness: Some(PtValue::Fixed(8)),
            ..CardFace::default()
        };
        face.card_type.core_types.push(CoreType::Creature);
        Arc::make_mut(&mut sc.state.card_face_registry).insert(RESULT.to_lowercase(), face);
        seed_meld_pair(
            &mut sc.state,
            "Vanille, Cheerful l'Cie",
            "Fang, Fearless l'Cie",
            RESULT,
        );
        sc.with_mana_pool(
            P0,
            vec![
                ManaUnit::new(ManaType::Black, ObjectId(9001), false, vec![]),
                ManaUnit::new(ManaType::Green, ObjectId(9002), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(9003), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(9004), false, vec![]),
                ManaUnit::new(ManaType::Colorless, ObjectId(9005), false, vec![]),
            ],
        );
        (sc.build(), vanille, fang)
    }

    fn pool_total(runner: &GameRunner) -> usize {
        runner
            .state()
            .players
            .iter()
            .find(|p| p.id == P0)
            .map(|p| p.mana_pool.total())
            .unwrap_or(0)
    }

    let execute = vanille_meld_execute();

    // ── ACCEPT: pay {3}{B}{G} → the gated meld fires. ───────────────────────
    {
        let (mut runner, vanille, fang) = setup();
        let resolved = build_resolved_from_def(&execute, vanille, P0);
        let mut events = Vec::new();
        resolve_ability_chain(runner.state_mut(), &resolved, &mut events, 0)
            .expect("Vanille meld execute resolves to the optional pay prompt");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            ),
            "reach-guard: the you-may-pay {{3}}{{B}}{{G}} prompt must be surfaced, got {:?}",
            runner.state().waiting_for
        );

        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .expect("accepting the optional pay is handled");

        let survivor = runner
            .state()
            .objects
            .get(&vanille)
            .expect("Vanille persists");
        assert_eq!(
            survivor.merged_components,
            vec![vanille, fang],
            "accept: the {{3}}{{B}}{{G}} pay was performed → Vanille + Fang melded"
        );
        assert_eq!(survivor.name, RESULT, "accept: survivor presents Ragnarok");
        assert!(
            !runner.state().battlefield.iter().any(|&id| id == fang),
            "accept: Fang is absorbed into the melded permanent"
        );
        assert_eq!(
            pool_total(&runner),
            0,
            "accept: the {{3}}{{B}}{{G}} was spent from the pool"
        );
    }

    // ── DECLINE (CR 118.12 discriminator): no pay → NO meld. ────────────────
    {
        let (mut runner, vanille, fang) = setup();
        let resolved = build_resolved_from_def(&execute, vanille, P0);
        let mut events = Vec::new();
        resolve_ability_chain(runner.state_mut(), &resolved, &mut events, 0)
            .expect("Vanille meld execute resolves to the optional pay prompt");
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { .. }
            ),
            "reach-guard: the pay prompt must be surfaced before declining, got {:?}",
            runner.state().waiting_for
        );

        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .expect("declining the optional pay is handled");

        let vanille_obj = runner
            .state()
            .objects
            .get(&vanille)
            .expect("Vanille persists");
        assert!(
            vanille_obj.merged_components.is_empty(),
            "decline: NO meld — reverting the OptionalEffectPerformed sub-gate would meld here"
        );
        assert!(
            runner.state().battlefield.iter().any(|&id| id == vanille)
                && runner.state().battlefield.iter().any(|&id| id == fang),
            "decline: both halves remain independent on the battlefield"
        );
        assert_eq!(
            pool_total(&runner),
            5,
            "decline: no mana was spent (CR 118.12: the cost is not paid)"
        );
    }
}

/// CR 508.4 / CR 701.42: Mishra's production Oracle ability selects every
/// legal defending player, planeswalker, and protected battle; the meld result
/// enters tapped and attacking the chosen destination without becoming a
/// declared attacker. A destination that disappears while the choice is open
/// produces a nonattacking entry that is still tapped.
#[test]
fn mishra_production_meld_entry_attack_destination_matrix() {
    use crate::game::combat::{AttackTarget, AttackerInfo, CombatState};
    use crate::game::scenario::{GameRunner, P0, P1};
    use crate::parser::oracle::parse_oracle_text;
    use crate::types::ability::{ChosenAttribute, EntryAttackDestination, PermanentEntryMode};
    use crate::types::actions::GameAction;
    use crate::types::counter::CounterType;

    const MISHRA: &str = "Whenever you attack, each opponent loses X life and you gain X life, \
        where X is the number of attacking creatures. If Mishra, Claimed by Gix and a creature \
        named Phyrexian Dragon Engine are attacking, and you both own and control them, exile \
        them, then meld them into Mishra, Lost to Phyrexia. It enters tapped and attacking.";
    const MISHRA_RESULT: &str = "Mishra, Lost to Phyrexia";

    fn find_meld(def: &crate::types::ability::AbilityDefinition) -> Option<Effect> {
        if matches!(def.effect.as_ref(), Effect::Meld { .. }) {
            return Some((*def.effect).clone());
        }
        def.sub_ability
            .as_deref()
            .and_then(find_meld)
            .or_else(|| def.else_ability.as_deref().and_then(find_meld))
            .or_else(|| def.mode_abilities.iter().find_map(find_meld))
    }

    fn production_effect() -> Effect {
        let parsed = parse_oracle_text(
            MISHRA,
            "Mishra, Claimed by Gix",
            &[],
            &["Legendary".to_string(), "Creature".to_string()],
            &[],
        );
        let effect = parsed
            .triggers
            .iter()
            .filter_map(|trigger| trigger.execute.as_deref())
            .find_map(find_meld)
            .expect("production Mishra Oracle text contains a meld child");
        assert!(matches!(
            effect,
            Effect::Meld {
                entry: PermanentEntryMode::TappedAndAttacking {
                    destination: EntryAttackDestination::AnyDefender
                },
                ..
            }
        ));
        effect
    }

    fn setup(effect: Effect) -> (GameRunner, ObjectId, ObjectId, ObjectId, ObjectId) {
        let mut sc = GameScenario::new();
        let mishra = sc.add_creature(P0, "Mishra, Claimed by Gix", 3, 5).id();
        let engine = sc.add_creature(P0, "Phyrexian Dragon Engine", 2, 2).id();
        let planeswalker = sc
            .add_creature(P1, "Defending Planeswalker", 1, 1)
            .as_planeswalker_with_loyalty("Test", 5)
            .id();
        let battle = sc.add_creature(P0, "Protected Battle", 1, 1).id();

        {
            let object = sc.state.objects.get_mut(&battle).unwrap();
            object.card_types.core_types.clear();
            object.card_types.core_types.push(CoreType::Battle);
            object.base_card_types.core_types.clear();
            object.base_card_types.core_types.push(CoreType::Battle);
            object.set_power(None);
            object.set_toughness(None);
            object.set_copiable_base_power(None);
            object.set_copiable_base_toughness(None);
            object.set_defense(Some(5));
            object.base_defense = Some(5);
            object
                .counters_mut(Reader::Outside)
                .insert(CounterType::Defense, 5);
        }
        sc.state
            .objects
            .get_mut(&battle)
            .unwrap()
            .chosen_attributes
            .push(ChosenAttribute::Player(P1));

        let mut result = CardFace {
            name: MISHRA_RESULT.to_string(),
            power: Some(PtValue::Fixed(9)),
            toughness: Some(PtValue::Fixed(9)),
            ..CardFace::default()
        };
        result.card_type.core_types.push(CoreType::Creature);
        Arc::make_mut(&mut sc.state.card_face_registry)
            .insert(MISHRA_RESULT.to_lowercase(), result);
        seed_meld_pair(
            &mut sc.state,
            "Mishra, Claimed by Gix",
            "Phyrexian Dragon Engine",
            MISHRA_RESULT,
        );
        sc.state.combat = Some(CombatState {
            attackers: vec![
                AttackerInfo::new(mishra, AttackTarget::Player(P1), P1),
                AttackerInfo::new(engine, AttackTarget::Player(P1), P1),
            ],
            ..CombatState::default()
        });
        let mut events = Vec::new();
        perform_meld(
            &mut sc.state,
            &ResolvedAbility::new(effect, Vec::new(), mishra, P0),
            &mut events,
        )
        .expect("production Mishra meld begins");
        assert!(matches!(
            sc.state.waiting_for,
            WaitingFor::MeldAttackTargetChoice { .. }
        ));
        (sc.build(), mishra, engine, planeswalker, battle)
    }

    let effect = production_effect();
    for destination in [
        AttackTarget::Player(P1),
        AttackTarget::Planeswalker(ObjectId(0)),
        AttackTarget::Battle(ObjectId(0)),
    ] {
        let (mut runner, mishra, _engine, planeswalker, battle) = setup(effect.clone());
        let destination = match destination {
            AttackTarget::Planeswalker(_) => AttackTarget::Planeswalker(planeswalker),
            AttackTarget::Battle(_) => AttackTarget::Battle(battle),
            player => player,
        };
        let expected_pin = crate::game::combat::bind_attack_target(runner.state(), destination);
        assert_eq!(
            expected_pin.is_some(),
            !matches!(destination, AttackTarget::Player(_))
        );
        let result = runner
            .act(GameAction::ChooseEntryAttackTarget {
                target: destination,
            })
            .expect("engine accepts an offered Mishra attack destination");
        let melded = &runner.state().objects[&mishra];
        assert!(melded.tapped);
        assert_eq!(melded.name, MISHRA_RESULT);
        assert!(runner
            .state()
            .combat
            .as_ref()
            .unwrap()
            .attackers
            .iter()
            .any(|attacker| attacker.object_id == mishra && attacker.attack_target == destination));
        assert!(!result
            .events
            .iter()
            .any(|event| matches!(event, GameEvent::AttackersDeclared { .. })));
        let entry_record = result.events.iter().find_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Battlefield,
                record,
                ..
            } if *object_id == mishra => Some(record.as_ref()),
            _ => None,
        });
        let entry_record = entry_record.expect("meld entry emits its authoritative snapshot");
        assert_eq!(entry_record.name, MISHRA_RESULT);
        assert!(entry_record.combat_status.attacking);
        assert_eq!(
            entry_record.combat_status.defending_player,
            Some(P1),
            "ETB observers must see the result already attacking"
        );
        // CR 506.3 + CR 508.4: the entry record also holds the declared
        // destination itself, not the player it collapses to.
        assert_eq!(
            entry_record.combat_status.attack_target,
            Some(destination),
            "the entry snapshot latches the chosen destination kind"
        );
        if let Some(pin) = expected_pin {
            let object = &runner.state().objects[&pin.object_id];
            assert_eq!(object.zone, Zone::Battlefield);
            assert_eq!(object.incarnation, pin.incarnation);
            assert!(!object.is_phased_out());
            match destination {
                AttackTarget::Planeswalker(_) => {
                    assert_eq!(object.base_loyalty, Some(5));
                    assert_eq!(object.loyalty(Reader::Outside), Some(5));
                    assert_eq!(object.counters(Reader::Outside)[&CounterType::Loyalty], 5);
                }
                AttackTarget::Battle(_) => {
                    assert_eq!(object.base_defense, Some(5));
                    assert_eq!(object.defense(Reader::Outside), Some(5));
                    assert_eq!(object.counters(Reader::Outside)[&CounterType::Defense], 5);
                }
                AttackTarget::Player(_) => unreachable!("players have no permanent pin"),
            }
            assert_eq!(
                crate::game::combat::bind_attack_target(runner.state(), destination),
                Some(pin)
            );
        }
        assert_eq!(
            entry_record.combat_status.attack_target_identity,
            expected_pin
        );
        assert_eq!(
            runner
                .state()
                .combat
                .as_ref()
                .unwrap()
                .attacked_permanents
                .get(&mishra)
                .copied(),
            expected_pin
        );
        assert_eq!(
            entry_record.combat_status.attack_target.is_some(),
            entry_record.combat_status.defending_player.is_some(),
            "attack_target is Some exactly when defending_player is"
        );
        // The refreshed `zone_changes_this_turn` row carries the same latch.
        let row = runner
            .state()
            .zone_changes_this_turn
            .iter()
            .rev()
            .find(|row| row.object_id == mishra && row.to_zone == Zone::Battlefield)
            .expect("the meld entry leaves a zone-change row");
        assert_eq!(row.combat_status.attack_target, Some(destination));
        assert_eq!(row.combat_status.attack_target_identity, expected_pin);
        assert_eq!(row.combat_status.defending_player, Some(P1));
    }

    let (mut runner, mishra, _engine, planeswalker, _battle) = setup(effect);
    crate::game::zones::move_to_zone(
        runner.state_mut(),
        planeswalker,
        Zone::Graveyard,
        &mut Vec::new(),
    );
    let result = runner
        .act(GameAction::ChooseEntryAttackTarget {
            target: AttackTarget::Planeswalker(planeswalker),
        })
        .expect("a formerly offered destination resolves through the stale fallback");
    assert!(
        runner.state().objects[&mishra].tapped,
        "the independent tapped entry modifier survives a stale attack destination"
    );
    assert!(!runner
        .state()
        .combat
        .as_ref()
        .unwrap()
        .attackers
        .iter()
        .any(|attacker| attacker.object_id == mishra));
    assert!(!result
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::AttackersDeclared { .. })));
    // CR 508.4a: a stale destination leaves the entrant not attacking, so the
    // entry snapshot latches neither a defending player nor an attack target.
    let stale_record = result
        .events
        .iter()
        .find_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Battlefield,
                record,
                ..
            } if *object_id == mishra => Some(record.as_ref()),
            _ => None,
        })
        .expect("the stale-destination entry still emits its snapshot");
    assert!(!stale_record.combat_status.attacking);
    assert_eq!(stale_record.combat_status.defending_player, None);
    assert_eq!(stale_record.combat_status.attack_target, None);
    assert_eq!(stale_record.combat_status.attack_target_identity, None);
}

/// CR 508.4 + CR 701.42: when the defending opponent is the only legal
/// destination, Mishra's production Oracle ability chooses it automatically.
/// The post-replacement liminal choice must reach both the ETB snapshot and the
/// committed combat state; no player prompt is needed for a singleton domain.
#[test]
fn mishra_single_defender_auto_target_enters_attacking() {
    use crate::game::combat::{AttackTarget, AttackerInfo, CombatState};
    use crate::parser::oracle::parse_oracle_text;
    use crate::types::ability::{EntryAttackDestination, PermanentEntryMode};

    const MISHRA: &str = "Whenever you attack, each opponent loses X life and you gain X life, \
        where X is the number of attacking creatures. If Mishra, Claimed by Gix and a creature \
        named Phyrexian Dragon Engine are attacking, and you both own and control them, exile \
        them, then meld them into Mishra, Lost to Phyrexia. It enters tapped and attacking.";
    const MISHRA_RESULT: &str = "Mishra, Lost to Phyrexia";

    fn find_meld(def: &crate::types::ability::AbilityDefinition) -> Option<Effect> {
        if matches!(def.effect.as_ref(), Effect::Meld { .. }) {
            return Some((*def.effect).clone());
        }
        def.sub_ability
            .as_deref()
            .and_then(find_meld)
            .or_else(|| def.else_ability.as_deref().and_then(find_meld))
            .or_else(|| def.mode_abilities.iter().find_map(find_meld))
    }

    let parsed = parse_oracle_text(
        MISHRA,
        "Mishra, Claimed by Gix",
        &[],
        &["Legendary".to_string(), "Creature".to_string()],
        &[],
    );
    let effect = parsed
        .triggers
        .iter()
        .filter_map(|trigger| trigger.execute.as_deref())
        .find_map(find_meld)
        .expect("production Mishra Oracle text contains a meld child");
    assert!(matches!(
        effect,
        Effect::Meld {
            entry: PermanentEntryMode::TappedAndAttacking {
                destination: EntryAttackDestination::AnyDefender
            },
            ..
        }
    ));

    let mut sc = GameScenario::new();
    let mishra = sc.add_creature(P0, "Mishra, Claimed by Gix", 3, 5).id();
    let engine = sc.add_creature(P0, "Phyrexian Dragon Engine", 2, 2).id();
    let mut result_face = CardFace {
        name: MISHRA_RESULT.to_string(),
        power: Some(PtValue::Fixed(9)),
        toughness: Some(PtValue::Fixed(9)),
        ..CardFace::default()
    };
    result_face.card_type.core_types.push(CoreType::Creature);
    Arc::make_mut(&mut sc.state.card_face_registry)
        .insert(MISHRA_RESULT.to_lowercase(), result_face);
    seed_meld_pair(
        &mut sc.state,
        "Mishra, Claimed by Gix",
        "Phyrexian Dragon Engine",
        MISHRA_RESULT,
    );
    sc.state.combat = Some(CombatState {
        attackers: vec![
            AttackerInfo::new(mishra, AttackTarget::Player(P1), P1),
            AttackerInfo::new(engine, AttackTarget::Player(P1), P1),
        ],
        ..CombatState::default()
    });

    let mut events = Vec::new();
    perform_meld(
        &mut sc.state,
        &ResolvedAbility::new(effect, Vec::new(), mishra, P0),
        &mut events,
    )
    .expect("production Mishra meld resolves with its singleton destination");

    assert!(matches!(sc.state.waiting_for, WaitingFor::Priority { .. }));
    assert!(sc.state.objects[&mishra].tapped);
    assert_eq!(sc.state.objects[&mishra].name, MISHRA_RESULT);
    assert!(sc
        .state
        .combat
        .as_ref()
        .unwrap()
        .attackers
        .iter()
        .any(|attacker| {
            attacker.object_id == mishra
                && attacker.attack_target == AttackTarget::Player(P1)
                && attacker.defending_player == P1
        }));
    let entry_record = events.iter().find_map(|event| match event {
        GameEvent::ZoneChanged {
            object_id,
            to: Zone::Battlefield,
            record,
            ..
        } if *object_id == mishra => Some(record.as_ref()),
        _ => None,
    });
    let entry_record = entry_record.expect("meld entry emits its authoritative snapshot");
    assert!(entry_record.combat_status.attacking);
    assert_eq!(entry_record.combat_status.defending_player, Some(P1));
    assert_eq!(
        entry_record.combat_status.attack_target,
        Some(AttackTarget::Player(P1))
    );
}

/// CR 614.12a + CR 707.9 + CR 508.4: an as-enters copy choice is finalized
/// before the meld entry's attacking status. Copying a noncreature therefore
/// produces a tapped, nonattacking permanent and a realized ETB snapshot.
#[test]
fn mishra_copy_as_enters_noncreature_is_not_attacking() {
    use crate::game::combat::{AttackTarget, AttackerInfo, CombatState};
    use crate::game::scenario::GameRunner;
    use crate::types::ability::TargetRef;
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, EntryAttackDestination, PermanentEntryMode,
        ReplacementDefinition, TargetFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::card_type::CardType;
    use crate::types::replacements::ReplacementEvent;

    const SOURCE: &str = "Mishra, Claimed by Gix";
    const PARTNER: &str = "Phyrexian Dragon Engine";
    const RESULT: &str = "Mishra, Lost to Phyrexia";

    let mut sc = GameScenario::new();
    let source = sc.add_creature(P0, SOURCE, 3, 5).id();
    let partner = sc.add_creature(P0, PARTNER, 2, 2).id();
    let copy_target = sc.add_creature(P1, "Powerstone Relic", 0, 0).id();
    {
        let target = sc.state.objects.get_mut(&copy_target).unwrap();
        target.card_types = CardType::default();
        target.card_types.core_types.push(CoreType::Artifact);
        target.base_card_types = target.card_types.clone();
        target.name = "Powerstone Relic".to_string();
        target.base_name = target.name.clone();
    }

    let mut result_face = CardFace {
        name: RESULT.to_string(),
        power: Some(PtValue::Fixed(9)),
        toughness: Some(PtValue::Fixed(9)),
        ..CardFace::default()
    };
    result_face.card_type.core_types.push(CoreType::Creature);
    result_face.replacements.push(
        ReplacementDefinition::new(ReplacementEvent::Moved)
            .valid_card(TargetFilter::SelfRef)
            .destination_zone(Zone::Battlefield)
            .execute(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::BecomeCopy {
                    target: TargetFilter::SpecificObject { id: copy_target },
                    recipient: crate::types::ability::CopyRecipient::Source,
                    duration: None,
                    mana_value_limit: None,
                    additional_modifications: Vec::new(),
                },
            )),
    );
    Arc::make_mut(&mut sc.state.card_face_registry).insert(RESULT.to_lowercase(), result_face);
    seed_meld_pair(&mut sc.state, SOURCE, PARTNER, RESULT);
    sc.state.combat = Some(CombatState {
        attackers: vec![
            AttackerInfo::new(source, AttackTarget::Player(P1), P1),
            AttackerInfo::new(partner, AttackTarget::Player(P1), P1),
        ],
        ..CombatState::default()
    });
    let effect = Effect::Meld {
        source: SOURCE.to_string(),
        partner: PARTNER.to_string(),
        result: RESULT.to_string(),
        source_filter: TargetFilter::SelfRef,
        partner_filter: TargetFilter::Any,
        entry: PermanentEntryMode::TappedAndAttacking {
            destination: EntryAttackDestination::AnyDefender,
        },
    };

    let mut first_events = Vec::new();
    perform_meld(
        &mut sc.state,
        &ResolvedAbility::new(effect, Vec::new(), source, P0),
        &mut first_events,
    )
    .unwrap();
    assert!(matches!(
        sc.state.waiting_for,
        WaitingFor::CopyTargetChoice { .. }
    ));
    assert!(
        !first_events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Battlefield,
                ..
            } if *object_id == source
        )),
        "the frontend entry event waits for the final copy snapshot"
    );

    let mut runner = GameRunner::from_state(sc.state);
    let result = runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(copy_target)),
        })
        .expect("copy target choice resolves");
    let copied = &runner.state().objects[&source];
    assert_eq!(copied.name, "Powerstone Relic");
    assert!(copied.tapped);
    assert!(!copied.card_types.core_types.contains(&CoreType::Creature));
    assert!(!runner
        .state()
        .combat
        .as_ref()
        .unwrap()
        .attackers
        .iter()
        .any(|attacker| attacker.object_id == source));
    let record = result.events.iter().find_map(|event| match event {
        GameEvent::ZoneChanged {
            object_id,
            to: Zone::Battlefield,
            record,
            ..
        } if *object_id == source => Some(record.as_ref()),
        _ => None,
    });
    let record = record.expect("the realized entry snapshot is emitted after the copy choice");
    assert_eq!(record.name, "Powerstone Relic");
    assert!(!record.combat_status.attacking);
    assert_eq!(record.combat_status.attack_target, None);
}

/// CR 613.1b + CR 508.4: a layer-2 control effect that starts applying only
/// after the meld identity exists makes the final controller choose among that
/// attacking team's legal destinations.
#[test]
fn mishra_final_controller_owns_attack_destination_choice() {
    use crate::game::combat::{AttackTarget, AttackerInfo, CombatState};
    use crate::game::scenario::GameRunner;
    use crate::types::ability::{
        ContinuousModification, Duration, EntryAttackDestination, FilterProp, PermanentEntryMode,
        TargetFilter, TypedFilter,
    };
    use crate::types::actions::GameAction;
    use crate::types::format::FormatConfig;

    const SOURCE: &str = "Mishra, Claimed by Gix";
    const PARTNER: &str = "Phyrexian Dragon Engine";
    const RESULT: &str = "Mishra, Lost to Phyrexia";

    let mut sc = GameScenario::new();
    sc.state = crate::types::game_state::GameState::new(FormatConfig::two_headed_giant(), 4, 42);
    sc.state.active_player = PlayerId(0);
    let source = sc.add_creature(PlayerId(0), SOURCE, 3, 5).id();
    let partner = sc.add_creature(PlayerId(0), PARTNER, 2, 2).id();
    let control_source = sc.add_creature(PlayerId(1), "Result Controller", 1, 1).id();
    let mut result_face = CardFace {
        name: RESULT.to_string(),
        power: Some(PtValue::Fixed(9)),
        toughness: Some(PtValue::Fixed(9)),
        ..CardFace::default()
    };
    result_face.card_type.core_types.push(CoreType::Creature);
    Arc::make_mut(&mut sc.state.card_face_registry).insert(RESULT.to_lowercase(), result_face);
    seed_meld_pair(&mut sc.state, SOURCE, PARTNER, RESULT);
    sc.state.add_transient_continuous_effect(
        control_source,
        PlayerId(1),
        Duration::Permanent,
        TargetFilter::Typed(TypedFilter::default().properties(vec![FilterProp::Named {
            name: RESULT.to_string(),
        }])),
        vec![ContinuousModification::ChangeController],
        None,
    );
    sc.state.combat = Some(CombatState {
        attackers: vec![
            AttackerInfo::new(source, AttackTarget::Player(PlayerId(2)), PlayerId(2)),
            AttackerInfo::new(partner, AttackTarget::Player(PlayerId(2)), PlayerId(2)),
        ],
        ..CombatState::default()
    });
    let effect = Effect::Meld {
        source: SOURCE.to_string(),
        partner: PARTNER.to_string(),
        result: RESULT.to_string(),
        source_filter: TargetFilter::SelfRef,
        partner_filter: TargetFilter::Any,
        entry: PermanentEntryMode::TappedAndAttacking {
            destination: EntryAttackDestination::AnyDefender,
        },
    };

    let mut events = Vec::new();
    perform_meld(
        &mut sc.state,
        &ResolvedAbility::new(effect, Vec::new(), source, PlayerId(0)),
        &mut events,
    )
    .unwrap();
    let WaitingFor::MeldAttackTargetChoice {
        player,
        ref valid_targets,
        ..
    } = sc.state.waiting_for
    else {
        panic!("final controller must receive the attack-destination choice")
    };
    assert_eq!(player, PlayerId(1));
    assert!(valid_targets.contains(&AttackTarget::Player(PlayerId(2))));
    assert!(valid_targets.contains(&AttackTarget::Player(PlayerId(3))));
    assert_eq!(sc.state.objects[&source].controller, PlayerId(1));

    let mut runner = GameRunner::from_state(sc.state);
    let result = runner
        .act(GameAction::ChooseEntryAttackTarget {
            target: AttackTarget::Player(PlayerId(3)),
        })
        .expect("final controller chooses a defending-team destination");
    assert!(runner
        .state()
        .combat
        .as_ref()
        .unwrap()
        .attackers
        .iter()
        .any(|attacker| {
            attacker.object_id == source
                && attacker.attack_target == AttackTarget::Player(PlayerId(3))
        }));
    let record = result.events.iter().find_map(|event| match event {
        GameEvent::ZoneChanged {
            object_id,
            to: Zone::Battlefield,
            record,
            ..
        } if *object_id == source => Some(record.as_ref()),
        _ => None,
    });
    let record = record.expect("choice emits the finalized entry snapshot");
    assert_eq!(record.controller, PlayerId(1));
    assert!(record.combat_status.attacking);
    assert_eq!(record.combat_status.defending_player, Some(PlayerId(3)));
    assert_eq!(
        record.combat_status.attack_target,
        Some(AttackTarget::Player(PlayerId(3)))
    );
}

// ---------------------------------------------------------------------------
// CR 303.4f + CR 303.4g for a CARD-BACKED liminal Aura entrant.
//
// A meld result is projected into `state.liminal_entries` and only becomes the
// live object once its approved battlefield delivery commits, so at the moment
// the entry consult runs, `state.objects[source_id]` is still the exiled
// front-face component card. An Aura meld result therefore reached the
// battlefield without ever being asked what it enchants: no CR 303.4f host
// choice, and — the part CR 303.4g forbids outright — no way to deny an entry
// that has no legal host. These drive `perform_meld` end to end.
// ---------------------------------------------------------------------------

const AURA_RESULT_NAME: &str = "Melded Shackles";

/// Seed an AURA meld result face (`Enchant creature`) plus its pair record.
fn seed_aura_result_face(state: &mut crate::types::game_state::GameState) {
    let mut face = CardFace {
        name: AURA_RESULT_NAME.to_string(),
        ..CardFace::default()
    };
    face.card_type.core_types.push(CoreType::Enchantment);
    face.card_type.subtypes.push("Aura".to_string());
    // CR 702.5a: the enchant ability is what defines a legal host.
    face.keywords.push(crate::types::keywords::Keyword::Enchant(
        crate::types::ability::TargetFilter::Typed(crate::types::ability::TypedFilter::creature()),
    ));
    Arc::make_mut(&mut state.card_face_registry).insert(AURA_RESULT_NAME.to_lowercase(), face);
    seed_meld_pair(
        state,
        "Gisela, the Broken Blade",
        "Bruna, the Fading Light",
        AURA_RESULT_NAME,
    );
}

/// A meld ability whose result is the Aura face above.
fn aura_meld_ability(source: ObjectId, controller: PlayerId) -> ResolvedAbility {
    ResolvedAbility::new(
        Effect::Meld {
            source: "Gisela, the Broken Blade".to_string(),
            partner: "Bruna, the Fading Light".to_string(),
            result: AURA_RESULT_NAME.to_string(),
            source_filter: crate::types::ability::TargetFilter::SelfRef,
            partner_filter: crate::types::ability::TargetFilter::Any,
            entry: crate::types::ability::PermanentEntryMode::Normal,
        },
        Vec::new(),
        source,
        controller,
    )
}

/// Both halves plus the Aura result face. `extra_host` adds an unrelated
/// creature that survives the meld exile and is therefore a legal CR 303.4f
/// host.
fn aura_meld_setup(extra_host: bool) -> (crate::types::game_state::GameState, ObjectId, ObjectId) {
    let mut sc = GameScenario::new();
    let source = sc.add_creature(P0, "Gisela, the Broken Blade", 4, 3).id();
    let partner = sc.add_creature(P0, "Bruna, the Fading Light", 5, 4).id();
    if extra_host {
        sc.add_creature(P1, "Grizzly Bears", 2, 2);
    }
    seed_aura_result_face(&mut sc.state);
    (sc.state, source, partner)
}

/// CR 303.4g: "If an Aura is entering the battlefield and there is no legal
/// object or player for it to enchant, the Aura remains in its current zone."
///
/// The meld halves are the only creatures in the game and the exile instruction
/// has already moved both of them, so when the melded Aura's entry is consulted
/// there is no legal host anywhere. The entry must be denied BEFORE it happens —
/// not taken and then swept by the CR 704.5m unattached-Aura state-based action,
/// which is an entry the rules say never occurred.
#[test]
fn unhosted_aura_meld_result_does_not_enter_and_both_halves_remain_in_exile() {
    let (mut state, source, partner) = aura_meld_setup(false);
    let mut events = Vec::new();

    perform_meld(&mut state, &aura_meld_ability(source, P0), &mut events).unwrap();

    // CR 303.4g: the entry did not happen. This is the assertion that flips when
    // the fix is reverted — pre-fix the consult read the exiled Gisela card (not
    // an Aura), skipped CR 303.4f/g entirely, and the melded Aura entered.
    let survivor = state.objects.get(&source).expect("source card persists");
    assert_eq!(
        survivor.zone,
        Zone::Exile,
        "CR 303.4g: with no legal host the Aura remains in its current zone (exile)"
    );
    assert!(
        !state.battlefield.iter().any(|&id| id == source),
        "CR 303.4g: the melded Aura must not be on the battlefield"
    );
    // CR 701.42c: a denied entry leaves BOTH physical cards in exile.
    let partner_obj = state.objects.get(&partner).expect("partner card persists");
    assert_eq!(partner_obj.zone, Zone::Exile);
    assert!(state.exile.iter().any(|&id| id == source));
    assert!(state.exile.iter().any(|&id| id == partner));
    // The denied entry is not observable: no battlefield `ZoneChanged` for it.
    assert!(
        !events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                to: Zone::Battlefield,
                ..
            } if *object_id == source
        )),
        "CR 303.4g: nothing may observe an entry the rule denies"
    );
    // Not absorbed either — the meld never completed.
    assert!(
        survivor.merged_components.is_empty(),
        "a denied entry must not leave a half-built melded permanent"
    );
}

/// CR 303.4f positive reach-guard for the test above.
///
/// Identical fixture except that one creature survives the meld exile. The same
/// consult now finds exactly one legal host and auto-attaches to it, which
/// proves the negative test above reaches the CR 303.4f/g arm rather than
/// short-circuiting somewhere upstream (a non-Aura entrant, an absent enchant
/// ability, or a projection the consult never looked at).
#[test]
fn hosted_aura_meld_result_enters_attached_to_its_only_legal_host() {
    let (mut state, source, partner) = aura_meld_setup(true);
    let host = state
        .battlefield
        .iter()
        .copied()
        .find(|id| state.objects[id].name == "Grizzly Bears")
        .expect("the extra host is on the battlefield");
    let mut events = Vec::new();

    perform_meld(&mut state, &aura_meld_ability(source, P0), &mut events).unwrap();

    let survivor = state.objects.get(&source).expect("survivor exists");
    assert_eq!(
        survivor.zone,
        Zone::Battlefield,
        "with a legal host the melded Aura does enter"
    );
    assert_eq!(survivor.name, AURA_RESULT_NAME);
    // CR 303.4f: "that player chooses what it will enchant as the Aura enters" —
    // with exactly one legal host there is no prompt, it is simply attached.
    assert_eq!(
        survivor.attached_to,
        Some(crate::game::game_object::AttachTarget::Object(host)),
        "CR 303.4f: the entering Aura is attached to its only legal host"
    );
    assert_eq!(
        survivor.merged_components,
        vec![source, partner],
        "the meld itself still completes normally"
    );
}

/// The face this database's Gisela conjures. `Effect::Conjure` is digital-only,
/// so a paper format's pool cannot hold the card that produces it.
const CONJURED_NAME: &str = "Conjured Bauble";

fn export_face(name: &str, oracle_id: &str) -> CardFace {
    let mut face = CardFace {
        name: name.to_string(),
        power: Some(PtValue::Fixed(4)),
        toughness: Some(PtValue::Fixed(3)),
        scryfall_oracle_id: Some(oracle_id.to_string()),
        ..CardFace::default()
    };
    face.card_type.core_types.push(CoreType::Creature);
    face
}

/// The meld pair, plus the face Gisela conjures, in the export's JSON shape.
/// The `meld` layout and the front/result shared oracle id are fixture
/// constructions, not export data; `meld_front_maps_to_result` reads that
/// shared id when reconstructed `CardRules` are absent.
fn meld_layout_export_db() -> CardDatabase {
    use crate::types::ability::{
        AbilityDefinition, AbilityKind, ConjureCard, ConjureSource, PermanentEntryMode,
        QuantityExpr, TargetFilter,
    };

    const SOURCE_ORACLE: &str = "gisela-the-broken-blade-oracle";
    const PARTNER_ORACLE: &str = "bruna-the-fading-light-oracle";

    let mut source = export_face("Gisela, the Broken Blade", SOURCE_ORACLE);
    source.abilities.push(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::Meld {
            source: "Gisela, the Broken Blade".to_string(),
            partner: "Bruna, the Fading Light".to_string(),
            result: RESULT_NAME.to_string(),
            source_filter: TargetFilter::SelfRef,
            partner_filter: TargetFilter::Any,
            entry: PermanentEntryMode::Normal,
        },
    ));
    source.abilities.push(AbilityDefinition::new(
        AbilityKind::Spell,
        Effect::Conjure {
            cards: vec![ConjureCard {
                source: ConjureSource::Named {
                    name: CONJURED_NAME.to_string(),
                },
                count: QuantityExpr::Fixed { value: 1 },
            }],
            destination: Zone::Hand,
            tapped: false,
            library_position: None,
            library_players: None,
        },
    ));
    let partner = export_face("Bruna, the Fading Light", PARTNER_ORACLE);
    let result_for_source = export_face(RESULT_NAME, SOURCE_ORACLE);
    let result_for_partner = export_face(RESULT_NAME, PARTNER_ORACLE);
    let conjured = export_face(CONJURED_NAME, "conjured-bauble-oracle");

    let mut export = serde_json::Map::new();
    for (key, face, layout) in [
        ("gisela, the broken blade", &source, "meld"),
        ("brisela, voice of nightmares", &result_for_source, "meld"),
        ("bruna, the fading light", &partner, "meld"),
        ("hidden partner meld result", &result_for_partner, "meld"),
        ("conjured bauble", &conjured, "normal"),
    ] {
        let mut json = serde_json::to_value(face).unwrap();
        // No face in the card-data export carries a `meld` layout, so this
        // fixture supplies the one `build_meld_pair_registry` reads.
        json["layout"] = serde_json::json!(layout);
        export.insert(key.to_string(), json);
    }
    CardDatabase::from_json_str(&serde_json::Value::Object(export).to_string())
        .expect("the fixture export parses")
}

/// CR 701.42: meld is a paper keyword action, so the registry's meld leg carries
/// no format gate. Both registries are built by production rehydration with
/// nothing hand-seeded, under a format whose pool admits no digital-only card —
/// where the conjure ability on the very same face is gated out.
#[test]
fn meld_resolves_under_a_format_that_forbids_digital_only_cards() {
    use crate::game::scenario_db::GameScenarioDbExt;

    let db = meld_layout_export_db();
    let mut sc = GameScenario::new();
    let source = sc.add_real_card(P0, "Gisela, the Broken Blade", Zone::Battlefield, &db);
    let partner = sc.add_real_card(P0, "Bruna, the Fading Light", Zone::Battlefield, &db);
    let mut state = sc.state;
    assert!(
        !state.format_config.format.admits_digital_only_cards(),
        "this scenario's format must be the closed side of the gate"
    );

    crate::game::printed_cards::rehydrate_game_from_card_db(&mut state, &db);

    let mut events = Vec::new();
    perform_meld(
        &mut state,
        &meld_ability(source, P0, "Bruna, the Fading Light"),
        &mut events,
    )
    .unwrap();

    // Reach guard: the meld resolved off a production-built registry, so the
    // conjure name's absence below is the gate's doing, not a fixture that never
    // reached the seed walk.
    let survivor = state.objects.get(&source).expect("survivor exists");
    assert_eq!(
        survivor.name, RESULT_NAME,
        "CR 701.42: meld is a paper keyword action, so the survivor is the meld result"
    );
    assert_eq!(survivor.merged_components, vec![source, partner]);
    assert!(
        !state
            .card_face_registry
            .contains_key(&CONJURED_NAME.to_lowercase()),
        "the digital leg on the same face is gated out"
    );
}

/// CR 701.42a: a meld card that enters mid-game (a debug spawn) brings its
/// combined back into the game's registry, exactly as a card that started in the
/// game would; its digital-only conjure target still follows the format gate.
#[test]
fn mid_game_entry_extends_the_registry_under_the_format_gate() {
    use crate::game::printed_cards::{extend_card_face_registry, outside_game_faces_for};
    use crate::types::format::{FormatConfig, GameFormat};
    use crate::types::game_state::GameState;

    let db = meld_layout_export_db();
    let source = db
        .get_face_by_name("Gisela, the Broken Blade")
        .expect("the fixture has the meld source");
    let faces = outside_game_faces_for(source, &db);
    let names = |faces: &[CardFace]| {
        faces
            .iter()
            .map(|face| face.name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&faces.paper), [RESULT_NAME]);
    assert_eq!(names(&faces.digital), [CONJURED_NAME]);

    for (format, admits_digital) in [(GameFormat::Standard, false), (GameFormat::Historic, true)] {
        let config = FormatConfig::for_format(format).expect("built-in format");
        let mut state = GameState::new(config, 2, 42);
        extend_card_face_registry(&mut state, &faces);
        assert!(
            state
                .card_face_registry
                .contains_key(&RESULT_NAME.to_lowercase()),
            "{format:?}: meld is a paper keyword action, so its result is always reachable"
        );
        assert_eq!(
            state
                .card_face_registry
                .contains_key(&CONJURED_NAME.to_lowercase()),
            admits_digital,
            "{format:?}: the conjure target follows the digital-only gate"
        );
    }
}
