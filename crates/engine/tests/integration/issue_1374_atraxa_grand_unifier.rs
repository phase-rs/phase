//! Regression: GitHub issue #1374 — Atraxa, Grand Unifier ETB must let the
//! controller choose from among the revealed library cards, not from the
//! graveyard (or any other stale tracked set).
//!
//! Oracle (ETB half):
//!   "When Atraxa enters, reveal the top ten cards of your library. For each
//!    card type, you may put a card of that type from among the revealed cards
//!    into your hand. Put the rest on the bottom of your library in a random
//!    order."
//!
//! Bug: `RevealTop` emits `CardsRevealed`, not `ZoneChanged`, so
//! `affected_objects_from_events` published an empty tracked set. `ChooseFromZone`
//! then fell back to `latest_tracked_set_id`, which could return a stale
//! graveyard/mill set from an earlier resolution — offering only graveyard cards.
//!
//! CR 701.20b: Revealing does not move cards; the choice pool is the revealed set.
//! CR 608.2d: "From among" restricts the resolution-time choice to that set.

use std::collections::HashSet;

use engine::game::coverage::card_face_gaps;
use engine::game::derived_views::derive_filtered_views;
use engine::game::effects::resolve_ability_chain;
use engine::game::engine::EngineError;
use engine::game::game_object::BackFaceData;
use engine::game::printed_cards::{apply_card_face_to_back_face, apply_card_face_to_object};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
use engine::game::zones::create_object;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    CardSelectionMode, ChooseFromZoneConstraint, Chooser, Effect, LibraryPosition, ResolvedAbility,
    TargetFilter, ZoneChoiceCandidateSource, ZoneOwner,
};
use engine::types::actions::GameAction;
use engine::types::card::{CardFace, LayoutKind};
use engine::types::card_type::{CardType, CoreType, Supertype};
use engine::types::confirmed_misparse::ConfirmedMisparses;
use engine::types::game_state::{CastPaymentMode, ExileLink, ExileLinkKind, GameState, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId, TrackedSetId};
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const ATRAXA_ETB: &str = "Flying, vigilance, deathtouch, lifelink\n\
    When Atraxa enters, reveal the top ten cards of your library. For each card type, \
    you may put a card of that type from among the revealed cards into your hand. \
    Put the rest on the bottom of your library in a random order. \
    (Artifact, battle, creature, enchantment, instant, land, planeswalker, and sorcery are card types.)";

fn distinct_card_type_categories() -> Vec<CoreType> {
    vec![
        CoreType::Artifact,
        CoreType::Battle,
        CoreType::Creature,
        CoreType::Enchantment,
        CoreType::Instant,
        CoreType::Land,
        CoreType::Planeswalker,
        CoreType::Sorcery,
    ]
}

/// Parser precondition: the ETB trigger must lower to RevealTop → ChooseFromZone.
#[test]
fn atraxa_parser_wires_reveal_top_to_distinct_card_type_choose() {
    let parsed = parse_oracle_text(
        ATRAXA_ETB,
        "Atraxa, Grand Unifier",
        &[],
        &["Creature".to_string()],
        &["Phyrexian".to_string(), "Angel".to_string()],
    );
    assert_eq!(parsed.triggers.len(), 1);
    let execute = parsed.triggers[0]
        .execute
        .as_ref()
        .expect("ETB trigger must have execute");
    assert!(
        matches!(&*execute.effect, Effect::RevealTop { count: 10, .. }),
        "top effect must be RevealTop(10), got {:?}",
        execute.effect
    );
    let choose = execute
        .sub_ability
        .as_ref()
        .expect("RevealTop must chain to ChooseFromZone");
    assert!(
        matches!(
            &*choose.effect,
            Effect::ChooseFromZone {
                up_to: true,
                constraint: Some(ChooseFromZoneConstraint::DistinctCardTypes { .. }),
                ..
            }
        ),
        "sub-ability must be ChooseFromZone with DistinctCardTypes, got {:?}",
        choose.effect
    );
}

/// Build the runtime fixture shared by the offering test and the
/// decline/rejection test: a P0 Atraxa source, ten revealed library cards
/// alternating creature/instant, one bottom-of-library card, and a stale
/// graveyard tracked set. The chain is resolved so the state parks at
/// `WaitingFor::ChooseFromZoneChoice`.
///
/// Returns `(state, library_top, padding, graveyard_trap)`.
fn atraxa_choice_fixture() -> (GameState, Vec<ObjectId>, ObjectId, ObjectId) {
    let mut state = GameState::new_two_player(42);
    let source = create_object(
        &mut state,
        CardId(900),
        P0,
        "Atraxa, Grand Unifier".to_string(),
        Zone::Battlefield,
    );

    let mut library_top = Vec::new();
    for i in 0..10 {
        let id = create_object(
            &mut state,
            CardId(i + 1),
            P0,
            format!("Top Card {i}"),
            Zone::Library,
        );
        let core_type = if i % 2 == 0 {
            CoreType::Creature
        } else {
            CoreType::Instant
        };
        state.objects.get_mut(&id).unwrap().card_types.core_types = vec![core_type];
        library_top.push(id);
    }
    let padding = create_object(
        &mut state,
        CardId(50),
        P0,
        "Library Bottom".to_string(),
        Zone::Library,
    );
    let graveyard_trap = create_object(
        &mut state,
        CardId(99),
        P0,
        "Graveyard Trap".to_string(),
        Zone::Graveyard,
    );
    state
        .tracked_object_sets
        .insert(TrackedSetId(7), vec![graveyard_trap]);
    state.next_tracked_set_id = 8;

    let categories = distinct_card_type_categories();
    let change_zone = Box::new(ResolvedAbility::new(
        Effect::ChangeZone {
            actor: engine::types::ability::LibraryInstructionActor::Controller,
            library_shuffle: Default::default(),
            origin: Some(Zone::Library),
            destination: Zone::Hand,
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
        vec![],
        source,
        P0,
    ));
    let choose = ResolvedAbility {
        sub_ability: Some(change_zone),
        ..ResolvedAbility::new(
            Effect::ChooseFromZone {
                count: categories.len() as u32,
                zone: Zone::Library,
                additional_zones: Vec::new(),
                zone_owner: ZoneOwner::Controller,
                filter: None,
                chooser: Chooser::Controller.into(),
                candidate_source: ZoneChoiceCandidateSource::Legacy,
                reciprocal_role: None,
                gather_role: None,
                up_to: true,
                selection: CardSelectionMode::Chosen,
                constraint: Some(ChooseFromZoneConstraint::DistinctCardTypes { categories }),
            },
            vec![],
            source,
            P0,
        )
    };
    let reveal = ResolvedAbility {
        sub_ability: Some(Box::new(choose)),
        ..ResolvedAbility::new(
            Effect::RevealTop {
                player: TargetFilter::Controller,
                count: 10,
            },
            vec![],
            source,
            P0,
        )
    };

    let mut events = Vec::new();
    resolve_ability_chain(&mut state, &reveal, &mut events, 0)
        .expect("Atraxa ETB reveal/choose chain must resolve");

    (state, library_top, padding, graveyard_trap)
}

/// Runtime regression: after RevealTop resolves, the choice modal must list the
/// ten revealed library cards — never a stale graveyard tracked set.
#[test]
fn atraxa_etb_choice_offers_revealed_library_not_graveyard() {
    let (state, library_top, padding, graveyard_trap) = atraxa_choice_fixture();

    match state.waiting_for {
        WaitingFor::ChooseFromZoneChoice { cards, up_to, .. } => {
            assert!(up_to, "per-card-type picks are optional (up_to)");
            assert_eq!(
                cards.len(),
                10,
                "choice pool must be exactly the ten revealed cards; got {cards:?}"
            );
            for id in &library_top {
                assert!(
                    cards.contains(id),
                    "revealed library card {id:?} must be choosable"
                );
            }
            assert!(
                !cards.contains(&graveyard_trap),
                "graveyard cards must never be offered (issue #1374)"
            );
            assert!(
                !cards.contains(&padding),
                "unrevealed library cards must not be offered"
            );
        }
        other => panic!("expected ChooseFromZoneChoice for Atraxa ETB, got {other:?}"),
    }
}

/// CR 608.2d: choosing ZERO cards from the per-card-type `ChooseFromZone`
/// (`up_to: true`) is the legal decline — the very optionality the swallow
/// auditor reads as evidence. The production `GameAction::SelectCards` path must
/// therefore accept an empty selection, while a selection that violates the
/// `DistinctCardTypes` constraint is rejected and leaves the prompt pending.
#[test]
fn atraxa_etb_decline_choose_zero_cards_is_accepted() {
    let (mut state, library_top, _padding, _graveyard_trap) = atraxa_choice_fixture();

    // Reach guard: the production prompt is pending with the ten revealed cards —
    // the same assertion the offering test makes — so the submissions below are
    // answered by the real resolution-choice handler.
    match &state.waiting_for {
        WaitingFor::ChooseFromZoneChoice {
            player,
            cards,
            up_to,
            ..
        } => {
            assert_eq!(*player, P0);
            assert!(*up_to, "per-card-type picks are optional (up_to)");
            assert_eq!(
                cards.len(),
                10,
                "choice pool must be the ten revealed cards"
            );
        }
        other => panic!("expected the Atraxa ChooseFromZoneChoice prompt, got {other:?}"),
    }

    // Paired negative: two cards of the SAME card type admit no injective
    // assignment to distinct card types, so `choose_from_zone::selection_satisfies_constraint`
    // rejects the submission and the prompt stays pending.
    let creature_a = library_top[0];
    let creature_b = library_top[2];
    assert!(
        state.objects[&creature_a].card_types.core_types == vec![CoreType::Creature]
            && state.objects[&creature_b].card_types.core_types == vec![CoreType::Creature],
        "reach: the negative needs two same-type cards"
    );
    let rejected = engine::game::engine::apply(
        &mut state,
        P0,
        GameAction::SelectCards {
            cards: vec![creature_a, creature_b],
        },
    );
    assert!(
        rejected.is_err(),
        "two cards of the same card type must violate DistinctCardTypes, got {rejected:?}"
    );
    assert!(
        matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }),
        "a rejected selection must leave the prompt pending"
    );

    // The decline: zero cards is a legal `up_to` selection.
    engine::game::engine::apply(&mut state, P0, GameAction::SelectCards { cards: vec![] })
        .expect("declining the per-card-type choice (zero cards) must be accepted");
    assert!(
        !matches!(state.waiting_for, WaitingFor::ChooseFromZoneChoice { .. }),
        "the answered prompt must not remain pending"
    );
}

// ---------------------------------------------------------------------------
// Production-path cast helpers for Atraxa, Grand Unifier (V1-V5, V7)
// ---------------------------------------------------------------------------

fn atraxa_mana_cost() -> ManaCost {
    ManaCost::Cost {
        shards: vec![
            ManaCostShard::Green,
            ManaCostShard::White,
            ManaCostShard::Blue,
            ManaCostShard::Black,
        ],
        generic: 3,
    }
}

fn atraxa_mana_pool() -> Vec<ManaUnit> {
    vec![
        ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
        ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
    ]
}

fn add_atraxa_to_hand(sc: &mut GameScenario, player: PlayerId) -> ObjectId {
    sc.add_creature_to_hand(player, "Atraxa, Grand Unifier", 7, 7)
        .as_legendary()
        .with_subtypes(vec!["Phyrexian", "Angel"])
        .with_mana_cost(atraxa_mana_cost())
        .from_oracle_text_with_keywords(
            &["Flying", "Vigilance", "Deathtouch", "Lifelink"],
            ATRAXA_ETB,
        )
        .id()
}

fn add_typed_library_top(
    runner: &mut GameRunner,
    player: PlayerId,
    name: &str,
    core_types: Vec<CoreType>,
    supertypes: Vec<Supertype>,
    subtypes: Vec<&str>,
) -> ObjectId {
    let state = runner.state_mut();
    let card_id = CardId(state.next_object_id);
    let id = create_object(state, card_id, player, name.to_string(), Zone::Library);
    let obj = state.objects.get_mut(&id).expect("library card exists");
    obj.card_types = CardType {
        supertypes,
        core_types,
        subtypes: subtypes.into_iter().map(str::to_string).collect(),
    };
    obj.base_card_types = obj.card_types.clone();
    let player_state = state
        .players
        .iter_mut()
        .find(|p| p.id == player)
        .expect("player exists");
    player_state.library.retain(|&oid| oid != id);
    player_state.library.insert(0, id);
    id
}

fn cast_from_hand(runner: &mut GameRunner, object_id: ObjectId) {
    let card_id = runner.state().objects[&object_id].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast spell from hand");
}

fn resolve_until_prompt_or_empty_stack(runner: &mut GameRunner) {
    for _ in 0..80 {
        match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("pass priority to resolve stack");
            }
            _ => return,
        }
    }
    panic!(
        "did not reach prompt or empty stack; waiting_for={:?}, stack_len={}",
        runner.state().waiting_for,
        runner.state().stack.len()
    );
}

/// Resolve only the top spell (Atraxa) so it enters the battlefield and puts
/// its ETB trigger onto the stack, stopping before the ETB trigger resolves.
fn cast_atraxa_until_etb_on_stack(runner: &mut GameRunner, atraxa: ObjectId) {
    cast_from_hand(runner, atraxa);
    // Both players pass priority on Atraxa spell -> Atraxa enters, ETB goes on stack.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes on Atraxa");
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes on Atraxa");
    assert_eq!(
        runner.state().objects[&atraxa].zone,
        Zone::Battlefield,
        "Atraxa must be on the battlefield after spell resolves"
    );
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Atraxa ETB trigger must be on the stack"
    );
}

fn build_face(
    name: &str,
    core_types: Vec<CoreType>,
    subtypes: Vec<&str>,
    mana_cost: ManaCost,
    oracle_text: &str,
) -> CardFace {
    let type_names: Vec<String> = core_types.iter().map(|ct| format!("{ct:?}")).collect();
    let subtype_names: Vec<String> = subtypes.iter().map(|s| (*s).to_string()).collect();
    let parsed = parse_oracle_text(oracle_text, name, &[], &type_names, &subtype_names);
    CardFace {
        name: name.to_string(),
        mana_cost,
        card_type: CardType {
            core_types,
            subtypes: subtype_names,
            ..Default::default()
        },
        oracle_text: Some(oracle_text.to_string()),
        keywords: parsed.extracted_keywords,
        abilities: parsed.abilities,
        triggers: parsed.triggers,
        static_abilities: parsed.statics,
        replacements: parsed.replacements,
        additional_cost: parsed.additional_cost,
        ..Default::default()
    }
}

fn attach_back_face(
    runner: &mut GameRunner,
    id: ObjectId,
    front: &CardFace,
    back: &CardFace,
    layout_kind: LayoutKind,
) {
    let obj = runner
        .state_mut()
        .objects
        .get_mut(&id)
        .expect("multi-face object exists");
    apply_card_face_to_object(obj, front);
    let mut back_data = BackFaceData::default();
    apply_card_face_to_back_face(&mut back_data, back);
    back_data.layout_kind = Some(layout_kind);
    obj.back_face = Some(back_data);
}

// ---------------------------------------------------------------------------
// V1: Full cast ETB, LastRevealed remainder provenance (not ExiledBySource),
//     random bottom order preserving unrevealed padding on top, choose-all,
//     and source-leaves-battlefield before ETB resolves (CR 113.7a).
// ---------------------------------------------------------------------------

/// CR 603.6a + CR 701.20a + CR 701.20b + CR 701.20d + CR 608.2c + CR 608.2d + CR 400.5:
/// Casting Atraxa from hand reveals the top 10 cards, lets P0 put one of each
/// card type into hand, and puts ONLY the unchosen revealed library cards on
/// the bottom in random order — leaving any `ExileLink` card linked to Atraxa
/// untouched in `Zone::Exile`.
#[test]
fn atraxa_cast_etb_puts_chosen_to_hand_and_rest_to_bottom_without_touching_exiled_by_source() {
    // Part A: Partial pick (3 chosen, 7 bottomed) across seeds with a live ExileLink on Atraxa.
    let mut distinct_bottom_orders: HashSet<Vec<String>> = HashSet::new();
    for seed in 1..=20u64 {
        let mut sc = GameScenario::new_n_player(2, seed);
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, atraxa_mana_pool());
        let atraxa = add_atraxa_to_hand(&mut sc, P0);
        let exiled_linked = sc
            .add_creature_to_exile(P0, "Exiled Linked Card", 2, 2)
            .id();
        let mut runner = sc.build();
        let padding = add_typed_library_top(
            &mut runner,
            P0,
            "Unrevealed Padding",
            vec![CoreType::Land],
            vec![],
            vec![],
        );

        let top_specs: [(&str, CoreType); 10] = [
            ("Top Creature 0", CoreType::Creature),
            ("Top Artifact 1", CoreType::Artifact),
            ("Top Instant 2", CoreType::Instant),
            ("Top Creature 3", CoreType::Creature),
            ("Top Artifact 4", CoreType::Artifact),
            ("Top Instant 5", CoreType::Instant),
            ("Top Sorcery 6", CoreType::Sorcery),
            ("Top Land 7", CoreType::Land),
            ("Top Enchantment 8", CoreType::Enchantment),
            ("Top Planeswalker 9", CoreType::Planeswalker),
        ];
        let mut top_ids = Vec::with_capacity(10);
        for (name, ct) in top_specs.iter().rev() {
            top_ids.push(add_typed_library_top(
                &mut runner,
                P0,
                name,
                vec![*ct],
                vec![],
                vec![],
            ));
        }
        top_ids.reverse();

        cast_atraxa_until_etb_on_stack(&mut runner, atraxa);

        // Attach a live ExileLink to Atraxa while its ETB is on the stack.
        runner.state_mut().exile_links.push(ExileLink {
            exiled_id: exiled_linked,
            source_id: atraxa,
            kind: ExileLinkKind::TrackedBySource,
            supplier: None,
        });

        resolve_until_prompt_or_empty_stack(&mut runner);

        // Positive reach-guard: ChooseFromZoneChoice opens with exact 10 revealed library cards.
        match &runner.state().waiting_for {
            WaitingFor::ChooseFromZoneChoice {
                player,
                cards,
                up_to,
                ..
            } => {
                assert_eq!(*player, P0);
                assert!(*up_to);
                assert_eq!(cards.len(), 10);
                for id in &top_ids {
                    assert!(cards.contains(id));
                }
                assert!(!cards.contains(&padding));
                assert!(!cards.contains(&exiled_linked));
            }
            other => panic!("expected ChooseFromZoneChoice, got {other:?}"),
        }

        // Choose 3 distinct types: Creature (0), Artifact (1), Instant (2).
        let chosen = vec![top_ids[0], top_ids[1], top_ids[2]];
        let unchosen: Vec<ObjectId> = top_ids[3..].to_vec();
        runner
            .act(GameAction::SelectCards {
                cards: chosen.clone(),
            })
            .expect("valid distinct-type selection must succeed");

        assert!(
            runner.state().stack.is_empty(),
            "ETB must complete after SelectCards"
        );
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "random-order bottom placement must not prompt for library ordering, got {:?}",
            runner.state().waiting_for
        );

        // Chosen cards are in P0's hand.
        for id in &chosen {
            assert_eq!(runner.state().objects[id].zone, Zone::Hand);
        }

        // Revert-failing provenance check: ExileLink card stays in Exile with its link intact.
        assert_eq!(
            runner.state().objects[&exiled_linked].zone,
            Zone::Exile,
            "PutChoiceRemainderOnBottom must NEVER move ExiledBySource cards out of exile"
        );
        assert!(
            runner
                .state()
                .exile_links
                .iter()
                .any(|link| link.exiled_id == exiled_linked && link.source_id == atraxa),
            "ExileLink on Atraxa must remain intact"
        );

        // Unrevealed padding is now on top of library[0], and the 7 unchosen revealed cards
        // occupy library[1..8] in randomized order.
        let lib = &runner.state().players[0].library;
        assert_eq!(lib.len(), 8);
        assert_eq!(
            lib[0], padding,
            "unrevealed padding must sit on top of library after bottoming remainder"
        );
        let bottom_set: HashSet<ObjectId> = lib.iter().skip(1).copied().collect();
        let expected_unchosen: HashSet<ObjectId> = unchosen.iter().copied().collect();
        assert_eq!(
            bottom_set, expected_unchosen,
            "all 7 unchosen revealed cards must move to the bottom of the library"
        );

        let bottom_names: Vec<String> = lib
            .iter()
            .skip(1)
            .map(|id| runner.state().objects[id].name.clone())
            .collect();
        distinct_bottom_orders.insert(bottom_names);
    }
    assert!(
        distinct_bottom_orders.len() > 1,
        "CR 400.5: random-order bottom placement must produce non-identical permutations across seeds"
    );

    // Part B (Sibling hostile): choose ALL revealed cards (3-card library of 3 distinct types)
    // while an ExileLink exists — exile must remain untouched.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, atraxa_mana_pool());
        let atraxa = add_atraxa_to_hand(&mut sc, P0);
        let exiled_linked = sc
            .add_creature_to_exile(P0, "Exiled Linked Card", 2, 2)
            .id();
        let mut runner = sc.build();
        let c_land = add_typed_library_top(
            &mut runner,
            P0,
            "Forest",
            vec![CoreType::Land],
            vec![],
            vec![],
        );
        let c_inst = add_typed_library_top(
            &mut runner,
            P0,
            "Lightning Bolt",
            vec![CoreType::Instant],
            vec![],
            vec![],
        );
        let c_crea = add_typed_library_top(
            &mut runner,
            P0,
            "Grizzly Bears",
            vec![CoreType::Creature],
            vec![],
            vec![],
        );

        cast_atraxa_until_etb_on_stack(&mut runner, atraxa);
        runner.state_mut().exile_links.push(ExileLink {
            exiled_id: exiled_linked,
            source_id: atraxa,
            kind: ExileLinkKind::TrackedBySource,
            supplier: None,
        });
        resolve_until_prompt_or_empty_stack(&mut runner);

        runner
            .act(GameAction::SelectCards {
                cards: vec![c_crea, c_inst, c_land],
            })
            .expect("choosing all 3 revealed distinct-type cards must succeed");

        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert!(runner.state().players[0].library.is_empty());
        assert_eq!(runner.state().objects[&exiled_linked].zone, Zone::Exile);
        for id in [c_crea, c_inst, c_land] {
            assert_eq!(runner.state().objects[&id].zone, Zone::Hand);
        }
    }

    // Part C (CR 113.7a sibling hostile): Atraxa destroyed while its ETB is on the stack.
    {
        const MURDER: &str = "Destroy target creature.";
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, atraxa_mana_pool());
        sc.with_mana_pool(
            P1,
            vec![
                ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
                ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
            ],
        );
        let atraxa = add_atraxa_to_hand(&mut sc, P0);
        let murder = sc
            .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
            .with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Black, ManaCostShard::Black],
                generic: 1,
            })
            .id();
        let mut runner = sc.build();
        let padding = add_typed_library_top(
            &mut runner,
            P0,
            "Unrevealed Padding",
            vec![CoreType::Land],
            vec![],
            vec![],
        );
        let top_crea = add_typed_library_top(
            &mut runner,
            P0,
            "Grizzly Bears",
            vec![CoreType::Creature],
            vec![],
            vec![],
        );
        let top_inst = add_typed_library_top(
            &mut runner,
            P0,
            "Lightning Bolt",
            vec![CoreType::Instant],
            vec![],
            vec![],
        );

        cast_atraxa_until_etb_on_stack(&mut runner, atraxa);
        // P0 passes priority on Atraxa's ETB; P1 casts Murder targeting Atraxa.
        runner.act(GameAction::PassPriority).expect("P0 passes");
        runner.cast(murder).target_object(atraxa).commit();
        resolve_until_prompt_or_empty_stack(&mut runner);

        assert_eq!(
            runner.state().objects[&atraxa].zone,
            Zone::Graveyard,
            "Murder must destroy Atraxa before its ETB resolves"
        );
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::ChooseFromZoneChoice { .. }
            ),
            "CR 113.7a: Atraxa's ETB must still resolve independently after Atraxa dies, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::SelectCards {
                cards: vec![top_crea],
            })
            .expect("select creature after Atraxa died");
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(runner.state().objects[&top_crea].zone, Zone::Hand);
        let lib_vec: Vec<ObjectId> = runner.state().players[0].library.iter().copied().collect();
        assert_eq!(lib_vec, vec![padding, top_inst]);
    }
}

// ---------------------------------------------------------------------------
// V2: Empty library (with stale tracked set + stale last_revealed_ids + ExileLink),
//     fewer than 10 cards, and 10-card decline (0 cards chosen).
// ---------------------------------------------------------------------------

/// CR 609.3 + CR 608.2d + CR 701.20b: empty library skips `ChooseFromZoneChoice`
/// without leaking stale tracked sets or touching `ExileLink`; `< 10` cards
/// reveals only what exists; declining (0 chosen) moves all revealed cards to bottom.
#[test]
fn atraxa_empty_library_fewer_than_ten_and_decline_paths() {
    // Part A: Empty library + stale tracked set + stale last_revealed_ids + ExileLink.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, atraxa_mana_pool());
        let atraxa = add_atraxa_to_hand(&mut sc, P0);
        let stale_gy = sc.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2).id();
        let exiled_linked = sc
            .add_creature_to_exile(P0, "Exiled Linked Card", 2, 2)
            .id();
        let mut runner = sc.build();

        cast_atraxa_until_etb_on_stack(&mut runner, atraxa);
        {
            let st = runner.state_mut();
            st.tracked_object_sets
                .insert(TrackedSetId(5), vec![stale_gy]);
            st.next_tracked_set_id = 6;
            st.last_revealed_ids = vec![stale_gy];
            st.exile_links.push(ExileLink {
                exiled_id: exiled_linked,
                source_id: atraxa,
                kind: ExileLinkKind::TrackedBySource,
                supplier: None,
            });
        }

        resolve_until_prompt_or_empty_stack(&mut runner);
        assert!(runner.state().stack.is_empty());
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "empty library must skip ChooseFromZoneChoice and return to Priority, got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(runner.state().objects[&stale_gy].zone, Zone::Graveyard);
        assert_eq!(
            runner.state().objects[&exiled_linked].zone,
            Zone::Exile,
            "empty library must never move ExileLink card out of exile"
        );
    }

    // Part B: Fewer than 10 cards (4 cards) + decline ([]).
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, atraxa_mana_pool());
        let atraxa = add_atraxa_to_hand(&mut sc, P0);
        let mut runner = sc.build();
        let mut four = Vec::new();
        for (name, ct) in [
            ("Card A", CoreType::Creature),
            ("Card B", CoreType::Artifact),
            ("Card C", CoreType::Instant),
            ("Card D", CoreType::Land),
        ] {
            four.push(add_typed_library_top(
                &mut runner,
                P0,
                name,
                vec![ct],
                vec![],
                vec![],
            ));
        }
        cast_from_hand(&mut runner, atraxa);
        resolve_until_prompt_or_empty_stack(&mut runner);

        match &runner.state().waiting_for {
            WaitingFor::ChooseFromZoneChoice { cards, .. } => {
                assert_eq!(cards.len(), 4, "4-card library must offer exact 4 cards");
                for id in &four {
                    assert!(cards.contains(id));
                }
            }
            other => panic!("expected ChooseFromZoneChoice for 4-card library, got {other:?}"),
        }
        runner
            .act(GameAction::SelectCards { cards: vec![] })
            .expect("declining 0 cards must succeed");
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(runner.state().players[0].library.len(), 4);
    }

    // Part C: 10-card library + padding, decline ([]) moves all 10 below padding.
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, atraxa_mana_pool());
        let atraxa = add_atraxa_to_hand(&mut sc, P0);
        let mut runner = sc.build();
        let padding = add_typed_library_top(
            &mut runner,
            P0,
            "Unrevealed Padding",
            vec![CoreType::Land],
            vec![],
            vec![],
        );
        let mut ten = Vec::new();
        for i in 0..10 {
            ten.push(add_typed_library_top(
                &mut runner,
                P0,
                &format!("Top Card {i}"),
                vec![CoreType::Creature],
                vec![],
                vec![],
            ));
        }
        cast_from_hand(&mut runner, atraxa);
        resolve_until_prompt_or_empty_stack(&mut runner);

        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ));
        runner
            .act(GameAction::SelectCards { cards: vec![] })
            .expect("declining all 10 cards must succeed");
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        let lib = &runner.state().players[0].library;
        assert_eq!(lib.len(), 11);
        assert_eq!(
            lib[0], padding,
            "padding must rise to top when all 10 are bottomed"
        );
        let bottom_set: HashSet<ObjectId> = lib.iter().skip(1).copied().collect();
        let expected: HashSet<ObjectId> = ten.into_iter().collect();
        assert_eq!(bottom_set, expected);
    }
}

// ---------------------------------------------------------------------------
// V3: CR 701.20a opponent visibility during ChooseFromZoneChoice and
//     CR 701.20d reveal retirement after bottom placement.
// ---------------------------------------------------------------------------

/// CR 701.20a + CR 701.20d + CR 401.2: Revealed cards MUST be visible to the
/// opponent (P1) while Atraxa's `ChooseFromZoneChoice` is open, unrevealed
/// library padding MUST remain hidden to both players, and after bottoming
/// every bottomed card is hidden again to both players with `revealed_cards` empty.
#[test]
fn atraxa_revealed_cards_are_public_to_opponent_during_choice_and_hidden_after_bottoming() {
    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, atraxa_mana_pool());
    let atraxa = add_atraxa_to_hand(&mut sc, P0);
    let private_hand_card = sc.add_creature_to_hand(P0, "Secret Hand Bear", 2, 2).id();
    let mut runner = sc.build();
    let padding = add_typed_library_top(
        &mut runner,
        P0,
        "Unrevealed Padding",
        vec![CoreType::Land],
        vec![],
        vec![],
    );
    let mut top_ids = Vec::with_capacity(10);
    let top_names: Vec<String> = (0..10).map(|i| format!("Revealed Card {i}")).collect();
    for (idx, name) in top_names.iter().enumerate().rev() {
        let ct = if idx == 0 {
            CoreType::Creature
        } else {
            CoreType::Instant
        };
        top_ids.push(add_typed_library_top(
            &mut runner,
            P0,
            name,
            vec![ct],
            vec![],
            vec![],
        ));
    }
    top_ids.reverse();

    cast_from_hand(&mut runner, atraxa);
    resolve_until_prompt_or_empty_stack(&mut runner);

    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "expected ChooseFromZoneChoice, got {:?}",
        runner.state().waiting_for
    );

    // While paused at ChooseFromZoneChoice: ALL 10 revealed cards are visible to BOTH P0 and P1.
    let view_p0 = filter_state_for_viewer(runner.state(), P0);
    let view_p1 = filter_state_for_viewer(runner.state(), P1);
    for (id, expected_name) in top_ids.iter().zip(top_names.iter()) {
        assert_eq!(
            view_p0.objects[id].name, *expected_name,
            "P0 must see revealed library card {expected_name}"
        );
        assert_eq!(
            view_p1.objects[id].name, *expected_name,
            "CR 701.20a: opponent P1 must see revealed library card {expected_name} during choice"
        );
    }
    assert_eq!(
        view_p0.objects[&padding].name, "Hidden Card",
        "unrevealed library card must stay hidden to P0 (CR 401.2)"
    );
    assert_eq!(
        view_p1.objects[&padding].name, "Hidden Card",
        "unrevealed library card must stay hidden to P1 (CR 401.2)"
    );

    // Pick card 0 (Creature) and card 1 (Instant); bottom cards 2..10.
    let chosen = vec![top_ids[0], top_ids[1]];
    let bottomed = &top_ids[2..];
    runner
        .act(GameAction::SelectCards {
            cards: chosen.clone(),
        })
        .expect("select 2 distinct-type cards");

    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(
        runner.state().revealed_cards.is_empty(),
        "CR 701.20d: revealed_cards must be empty after resolution completes"
    );

    let after_p0 = filter_state_for_viewer(runner.state(), P0);
    let after_p1 = filter_state_for_viewer(runner.state(), P1);
    assert_eq!(
        after_p1.objects[&private_hand_card].name, "Hidden Card",
        "unrevealed card in P0's hand must stay hidden to opponent P1"
    );
    for (idx, id) in chosen.iter().enumerate() {
        assert_eq!(after_p0.objects[id].name, top_names[idx]);
        assert!(
            runner.state().public_revealed_cards.contains(id),
            "CR 701.20a: public reveal survives the move of a chosen card into P0's hand"
        );
        assert_eq!(
            after_p1.objects[id].name, top_names[idx],
            "opponent P1 still identifies the publicly revealed card moved into P0's hand"
        );
    }
    for id in bottomed {
        assert!(
            !runner.state().public_revealed_cards.contains(id),
            "CR 701.20d + CR 401.2: bottomed library cards must retire public_revealed_cards"
        );
        assert_eq!(
            after_p0.objects[id].name, "Hidden Card",
            "CR 701.20d + CR 401.2: bottomed cards must be hidden to P0"
        );
        assert_eq!(
            after_p1.objects[id].name, "Hidden Card",
            "CR 701.20d + CR 401.2: bottomed cards must be hidden to P1"
        );
    }
}

// ---------------------------------------------------------------------------
// V4: All 9 card types (incl. Battle & Kindred), multi-type bipartite
//     assignment (Atraxa ruling), and supertype/subtype exclusion.
// ---------------------------------------------------------------------------

/// CR 205.2a + CR 300.1 + CR 308 + CR 608.2d: all 9 card types are selectable,
/// multi-type cards use bipartite assignment, over-saturated sets are rejected,
/// and supertypes/subtypes (Legendary, different creature subtypes) do not count.
#[test]
fn atraxa_distinct_card_types_bipartite_multi_type_kindred_battle_and_supertype_exclusion() {
    // Part A: Multi-type bipartite matching & supertype/subtype rejection.
    let setup_part_a = || {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, atraxa_mana_pool());
        let atraxa = add_atraxa_to_hand(&mut sc, P0);
        let mut runner = sc.build();

        let art_crea_1 = add_typed_library_top(
            &mut runner,
            P0,
            "Artifact Creature A",
            vec![CoreType::Artifact, CoreType::Creature],
            vec![],
            vec!["Construct"],
        );
        let art_crea_2 = add_typed_library_top(
            &mut runner,
            P0,
            "Artifact Creature B",
            vec![CoreType::Artifact, CoreType::Creature],
            vec![],
            vec!["Golem"],
        );
        let ench_crea = add_typed_library_top(
            &mut runner,
            P0,
            "Enchantment Creature",
            vec![CoreType::Enchantment, CoreType::Creature],
            vec![],
            vec!["Nymph"],
        );
        let solo_art = add_typed_library_top(
            &mut runner,
            P0,
            "Sol Ring",
            vec![CoreType::Artifact],
            vec![],
            vec![],
        );
        let leg_crea_a = add_typed_library_top(
            &mut runner,
            P0,
            "Legendary Creature A",
            vec![CoreType::Creature],
            vec![Supertype::Legendary],
            vec!["Elf"],
        );
        let leg_crea_b = add_typed_library_top(
            &mut runner,
            P0,
            "Legendary Creature B",
            vec![CoreType::Creature],
            vec![Supertype::Legendary],
            vec!["Goblin"],
        );
        cast_from_hand(&mut runner, atraxa);
        resolve_until_prompt_or_empty_stack(&mut runner);
        let WaitingFor::ChooseFromZoneChoice { cards, .. } = &runner.state().waiting_for else {
            panic!(
                "expected ChooseFromZoneChoice, got {:?}",
                runner.state().waiting_for
            );
        };
        for id in [
            art_crea_1, art_crea_2, ench_crea, solo_art, leg_crea_a, leg_crea_b,
        ] {
            assert!(
                cards.contains(&id),
                "reach-guard: candidate {id:?} must be offered in ChooseFromZoneChoice"
            );
        }
        (
            runner, art_crea_1, art_crea_2, ench_crea, solo_art, leg_crea_a, leg_crea_b,
        )
    };

    {
        let (mut runner, art_crea_1, art_crea_2, ench_crea, solo_art, leg_crea_a, leg_crea_b) =
            setup_part_a();

        // Negative 1: 3 cards covering only {Artifact, Creature} must be rejected.
        let err = runner.act(GameAction::SelectCards {
            cards: vec![art_crea_1, solo_art, leg_crea_a],
        });
        assert!(
            matches!(
                err,
                Err(EngineError::InvalidAction(ref msg))
                    if msg == "Selected cards do not satisfy the tracked-set choice constraint"
            ),
            "3 cards covering only Artifact + Creature must be rejected by DistinctCardTypes; got {err:?}"
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ));

        // Negative 2: Two Legendary Creatures with different subtypes share only Creature.
        let err = runner.act(GameAction::SelectCards {
            cards: vec![leg_crea_a, leg_crea_b],
        });
        assert!(
            matches!(
                err,
                Err(EngineError::InvalidAction(ref msg))
                    if msg == "Selected cards do not satisfy the tracked-set choice constraint"
            ),
            "supertypes (Legendary) and subtypes (Elf/Goblin) are not card types; got {err:?}"
        );
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ));

        // Positive reach-guard: [Artifact Creature A, Enchantment Creature, Legendary Creature A]
        // covers {Artifact, Enchantment, Creature}.
        runner
            .act(GameAction::SelectCards {
                cards: vec![art_crea_1, ench_crea, leg_crea_a],
            })
            .expect("bipartite assignment {Artifact, Enchantment, Creature} must succeed");
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().objects[&art_crea_1].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&ench_crea].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&leg_crea_a].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&art_crea_2].zone, Zone::Library);
    }

    // Paired positive reach-guard for `solo_art` and `leg_crea_b`: both are positively
    // accepted when covering distinct types ({Artifact, Creature}).
    {
        let (mut runner, _art_crea_1, _art_crea_2, _ench_crea, solo_art, _leg_crea_a, leg_crea_b) =
            setup_part_a();
        runner
            .act(GameAction::SelectCards {
                cards: vec![solo_art, leg_crea_b],
            })
            .expect(
                "reach-guard: Sol Ring (Artifact) + Legendary Creature B (Creature) must succeed",
            );
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(runner.state().objects[&solo_art].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&leg_crea_b].zone, Zone::Hand);
    }

    // Part B: Two Artifact Creatures accepted (covering Artifact + Creature).
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, atraxa_mana_pool());
        let atraxa = add_atraxa_to_hand(&mut sc, P0);
        let mut runner = sc.build();
        let ac1 = add_typed_library_top(
            &mut runner,
            P0,
            "Artifact Creature A",
            vec![CoreType::Artifact, CoreType::Creature],
            vec![],
            vec![],
        );
        let ac2 = add_typed_library_top(
            &mut runner,
            P0,
            "Artifact Creature B",
            vec![CoreType::Artifact, CoreType::Creature],
            vec![],
            vec![],
        );
        cast_from_hand(&mut runner, atraxa);
        resolve_until_prompt_or_empty_stack(&mut runner);
        runner
            .act(GameAction::SelectCards {
                cards: vec![ac1, ac2],
            })
            .expect("two Artifact Creatures cover Artifact + Creature");
        assert_eq!(runner.state().objects[&ac1].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&ac2].zone, Zone::Hand);
    }

    // Part C: All 9 card types simultaneously (incl. Battle and Kindred Instant + Instant).
    {
        let mut sc = GameScenario::new();
        sc.at_phase(Phase::PreCombatMain);
        sc.with_mana_pool(P0, atraxa_mana_pool());
        let atraxa = add_atraxa_to_hand(&mut sc, P0);
        let mut runner = sc.build();
        let all_nine = vec![
            add_typed_library_top(
                &mut runner,
                P0,
                "Sol Ring",
                vec![CoreType::Artifact],
                vec![],
                vec![],
            ),
            add_typed_library_top(
                &mut runner,
                P0,
                "Invasion of Fiora",
                vec![CoreType::Battle],
                vec![],
                vec!["Siege"],
            ),
            add_typed_library_top(
                &mut runner,
                P0,
                "Grizzly Bears",
                vec![CoreType::Creature],
                vec![],
                vec!["Bear"],
            ),
            add_typed_library_top(
                &mut runner,
                P0,
                "Pacifism",
                vec![CoreType::Enchantment],
                vec![],
                vec!["Aura"],
            ),
            add_typed_library_top(
                &mut runner,
                P0,
                "Lightning Bolt",
                vec![CoreType::Instant],
                vec![],
                vec![],
            ),
            add_typed_library_top(
                &mut runner,
                P0,
                "Kindred Instant Card",
                vec![CoreType::Kindred, CoreType::Instant],
                vec![],
                vec!["Goblin"],
            ),
            add_typed_library_top(
                &mut runner,
                P0,
                "Forest",
                vec![CoreType::Land],
                vec![],
                vec!["Forest"],
            ),
            add_typed_library_top(
                &mut runner,
                P0,
                "Jace, the Mind Sculptor",
                vec![CoreType::Planeswalker],
                vec![],
                vec!["Jace"],
            ),
            add_typed_library_top(
                &mut runner,
                P0,
                "Divination",
                vec![CoreType::Sorcery],
                vec![],
                vec![],
            ),
        ];
        cast_from_hand(&mut runner, atraxa);
        resolve_until_prompt_or_empty_stack(&mut runner);

        runner
            .act(GameAction::SelectCards {
                cards: all_nine.clone(),
            })
            .expect("all 9 card types (incl. Battle + Kindred) must be selectable");
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        for id in all_nine {
            assert_eq!(runner.state().objects[&id].zone, Zone::Hand);
        }
    }
}

// ---------------------------------------------------------------------------
// V5: CR 709.4c off-stack split-card card types vs Adventure (CR 716.4) &
//     MDFC (CR 712.6a) negative controls.
// ---------------------------------------------------------------------------

struct AtraxaMultifaceCards {
    commit_memory: ObjectId,
    bolt: ObjectId,
    divination: ObjectId,
    bonecrusher: ObjectId,
    bear: ObjectId,
    bala_ged: ObjectId,
}

fn setup_atraxa_multiface_choice() -> (GameRunner, AtraxaMultifaceCards) {
    const COMMIT: &str =
        "Put target spell or nonland permanent into its owner's library second from the top.";
    const MEMORY: &str = "Aftermath (Cast this spell only from your graveyard. Then exile it.)\nEach player shuffles their hand and graveyard into their library, then draws seven cards.";
    const BONECRUSHER_GIANT: &str = "Whenever this creature becomes the target of a spell, this creature deals 2 damage to that spell's controller.";
    const STOMP: &str = "Damage can't be prevented this turn. Stomp deals 2 damage to any target.";
    const BALA_GED_RECOVERY: &str = "Return target card from your graveyard to your hand.";
    const BALA_GED_SANCTUARY: &str = "This land enters tapped.\n{T}: Add {G}.";

    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, atraxa_mana_pool());
    let atraxa = add_atraxa_to_hand(&mut sc, P0);

    let commit_memory = sc.add_card_to_library_top(P0, "Commit");
    let bonecrusher = sc.add_card_to_library_top(P0, "Bonecrusher Giant");
    let bala_ged = sc.add_card_to_library_top(P0, "Bala Ged Recovery");

    let mut runner = sc.build();
    let bolt = add_typed_library_top(
        &mut runner,
        P0,
        "Lightning Bolt",
        vec![CoreType::Instant],
        vec![],
        vec![],
    );
    let divination = add_typed_library_top(
        &mut runner,
        P0,
        "Divination",
        vec![CoreType::Sorcery],
        vec![],
        vec![],
    );
    let bear = add_typed_library_top(
        &mut runner,
        P0,
        "Grizzly Bears",
        vec![CoreType::Creature],
        vec![],
        vec!["Bear"],
    );

    let commit_face = build_face(
        "Commit",
        vec![CoreType::Instant],
        vec![],
        ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        },
        COMMIT,
    );
    let memory_face = build_face(
        "Memory",
        vec![CoreType::Sorcery],
        vec![],
        ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 4,
        },
        MEMORY,
    );
    attach_back_face(
        &mut runner,
        commit_memory,
        &commit_face,
        &memory_face,
        LayoutKind::Split,
    );

    let bonecrusher_face = build_face(
        "Bonecrusher Giant",
        vec![CoreType::Creature],
        vec!["Giant"],
        ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        },
        BONECRUSHER_GIANT,
    );
    let stomp_face = build_face(
        "Stomp",
        vec![CoreType::Instant],
        vec!["Adventure"],
        ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        },
        STOMP,
    );
    attach_back_face(
        &mut runner,
        bonecrusher,
        &bonecrusher_face,
        &stomp_face,
        LayoutKind::Adventure,
    );

    let recovery_face = build_face(
        "Bala Ged Recovery",
        vec![CoreType::Sorcery],
        vec![],
        ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 2,
        },
        BALA_GED_RECOVERY,
    );
    let sanctuary_face = build_face(
        "Bala Ged Sanctuary",
        vec![CoreType::Land],
        vec![],
        ManaCost::NoCost,
        BALA_GED_SANCTUARY,
    );
    attach_back_face(
        &mut runner,
        bala_ged,
        &recovery_face,
        &sanctuary_face,
        LayoutKind::Modal,
    );

    cast_from_hand(&mut runner, atraxa);
    resolve_until_prompt_or_empty_stack(&mut runner);
    let WaitingFor::ChooseFromZoneChoice { cards, .. } = &runner.state().waiting_for else {
        panic!(
            "expected ChooseFromZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    for id in [commit_memory, bolt, divination, bonecrusher, bear, bala_ged] {
        assert!(
            cards.contains(&id),
            "reach-guard: candidate {id:?} must be offered in ChooseFromZoneChoice"
        );
    }

    (
        runner,
        AtraxaMultifaceCards {
            commit_memory,
            bolt,
            divination,
            bonecrusher,
            bear,
            bala_ged,
        },
    )
}

/// CR 709.4c + CR 712.6a + CR 716.4: In the library during Atraxa's choice,
/// `Commit // Memory` (Instant // Sorcery) has BOTH Instant and Sorcery card
/// types, while `Bonecrusher Giant // Stomp` (Adventure) has only Creature and
/// `Bala Ged Recovery // Bala Ged Sanctuary` (MDFC) has only Sorcery.
#[test]
fn atraxa_split_card_exposes_both_halves_while_adventure_and_mdfc_use_front_only() {
    let (mut runner, cards) = setup_atraxa_multiface_choice();

    // Negative 1 (CR 709.4c bound): [Commit // Memory, Lightning Bolt, Divination] is 3 cards
    // sharing only {Instant, Sorcery} -> rejected by DistinctCardTypes constraint.
    let err = runner.act(GameAction::SelectCards {
        cards: vec![cards.commit_memory, cards.bolt, cards.divination],
    });
    assert!(
        matches!(
            err,
            Err(EngineError::InvalidAction(ref msg))
                if msg == "Selected cards do not satisfy the tracked-set choice constraint"
        ),
        "3 cards covering only Instant + Sorcery must be rejected by DistinctCardTypes; got {err:?}"
    );

    // Negative 2 (CR 716.4): Adventure Stomp (Instant) does not count in library ->
    // [Bonecrusher Giant // Stomp, Grizzly Bears] both only have Creature -> rejected.
    let err = runner.act(GameAction::SelectCards {
        cards: vec![cards.bonecrusher, cards.bear],
    });
    assert!(
        matches!(
            err,
            Err(EngineError::InvalidAction(ref msg))
                if msg == "Selected cards do not satisfy the tracked-set choice constraint"
        ),
        "CR 716.4: Adventure card in library must NOT expose its Adventure Instant type; got {err:?}"
    );

    // Negative 3 (CR 712.6a): MDFC back Bala Ged Sanctuary (Land) does not count in library ->
    // [Bala Ged Recovery // Bala Ged Sanctuary, Divination] both only have Sorcery -> rejected.
    let err = runner.act(GameAction::SelectCards {
        cards: vec![cards.bala_ged, cards.divination],
    });
    assert!(
        matches!(
            err,
            Err(EngineError::InvalidAction(ref msg))
                if msg == "Selected cards do not satisfy the tracked-set choice constraint"
        ),
        "CR 712.6a: MDFC in library must NOT expose its back-face Land type; got {err:?}"
    );

    // Revert-failing positive (CR 709.4c): [Commit // Memory, Lightning Bolt] IS accepted
    // (Commit // Memory covers Sorcery, Lightning Bolt covers Instant).
    runner
        .act(GameAction::SelectCards {
            cards: vec![cards.commit_memory, cards.bolt],
        })
        .expect("CR 709.4c: Commit // Memory + Lightning Bolt must satisfy DistinctCardTypes");

    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(
        runner.state().objects[&cards.commit_memory].zone,
        Zone::Hand
    );
    assert_eq!(runner.state().objects[&cards.bolt].zone, Zone::Hand);
    assert_eq!(
        runner.state().objects[&cards.bonecrusher].zone,
        Zone::Library
    );
    assert_eq!(runner.state().objects[&cards.bala_ged].zone, Zone::Library);

    // Paired positive reach-guard for Bonecrusher Giant (CR 716.4): individually eligible as Creature.
    {
        let (mut runner, cards) = setup_atraxa_multiface_choice();
        runner
            .act(GameAction::SelectCards {
                cards: vec![cards.bonecrusher, cards.bolt],
            })
            .expect(
                "reach-guard: Bonecrusher Giant (Creature) + Lightning Bolt (Instant) must succeed",
            );
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(runner.state().objects[&cards.bonecrusher].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&cards.bolt].zone, Zone::Hand);
    }

    // Paired positive reach-guard for Bala Ged Recovery (CR 712.6a): individually eligible as Sorcery.
    {
        let (mut runner, cards) = setup_atraxa_multiface_choice();
        runner
            .act(GameAction::SelectCards {
                cards: vec![cards.bala_ged, cards.bear],
            })
            .expect(
                "reach-guard: Bala Ged Recovery (Sorcery) + Grizzly Bears (Creature) must succeed",
            );
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(runner.state().objects[&cards.bala_ged].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&cards.bear].zone, Zone::Hand);
    }

    // Paired positive reach-guard for Divination (Sorcery): positively accepted alongside a Creature.
    {
        let (mut runner, cards) = setup_atraxa_multiface_choice();
        runner
            .act(GameAction::SelectCards {
                cards: vec![cards.divination, cards.bear],
            })
            .expect("reach-guard: Divination (Sorcery) + Grizzly Bears (Creature) must succeed");
        assert!(runner.state().stack.is_empty());
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        assert_eq!(runner.state().objects[&cards.divination].zone, Zone::Hand);
        assert_eq!(runner.state().objects[&cards.bear].zone, Zone::Hand);
    }
}

/// CR 709.4c + CR 712.6a + CR 716.4 + CR 400.2: `derive_filtered_views`
/// projects engine-authored `choice_card_types` for the authorized chooser
/// during a `DistinctCardTypes` `ChooseFromZoneChoice`, excludes unrevealed
/// library cards, withholds the map from opponents and unseated spectators,
/// and clears it once the choice completes.
#[test]
fn atraxa_derived_views_projects_effective_choice_card_types_for_chooser_only() {
    const COMMIT: &str =
        "Put target spell or nonland permanent into its owner's library second from the top.";
    const MEMORY: &str = "Aftermath (Cast this spell only from your graveyard. Then exile it.)\nEach player shuffles their hand and graveyard into their library, then draws seven cards.";
    const BONECRUSHER_GIANT: &str = "Whenever this creature becomes the target of a spell, this creature deals 2 damage to that spell's controller.";
    const STOMP: &str = "Damage can't be prevented this turn. Stomp deals 2 damage to any target.";
    const BALA_GED_RECOVERY: &str = "Return target card from your graveyard to your hand.";
    const BALA_GED_SANCTUARY: &str = "This land enters tapped.\n{T}: Add {G}.";

    let mut sc = GameScenario::new();
    sc.at_phase(Phase::PreCombatMain);
    sc.with_mana_pool(P0, atraxa_mana_pool());
    let atraxa = add_atraxa_to_hand(&mut sc, P0);
    let mut runner = sc.build();

    // Stage an exact 11-card library: `padding` at index 10 (bottom, unrevealed),
    // topped by 4 Forest filler cards and the 6 named multiface/control cards in the top 10.
    let padding = add_typed_library_top(
        &mut runner,
        P0,
        "Forest",
        vec![CoreType::Land],
        vec![],
        vec!["Forest"],
    );
    for _ in 0..4 {
        add_typed_library_top(
            &mut runner,
            P0,
            "Forest",
            vec![CoreType::Land],
            vec![],
            vec!["Forest"],
        );
    }
    let commit_memory = add_typed_library_top(
        &mut runner,
        P0,
        "Commit",
        vec![CoreType::Instant],
        vec![],
        vec![],
    );
    let bolt = add_typed_library_top(
        &mut runner,
        P0,
        "Lightning Bolt",
        vec![CoreType::Instant],
        vec![],
        vec![],
    );
    let bonecrusher = add_typed_library_top(
        &mut runner,
        P0,
        "Bonecrusher Giant",
        vec![CoreType::Creature],
        vec![],
        vec!["Giant"],
    );
    let bear = add_typed_library_top(
        &mut runner,
        P0,
        "Grizzly Bears",
        vec![CoreType::Creature],
        vec![],
        vec!["Bear"],
    );
    let bala_ged = add_typed_library_top(
        &mut runner,
        P0,
        "Bala Ged Recovery",
        vec![CoreType::Sorcery],
        vec![],
        vec![],
    );
    let divination = add_typed_library_top(
        &mut runner,
        P0,
        "Divination",
        vec![CoreType::Sorcery],
        vec![],
        vec![],
    );

    assert_eq!(
        runner.state().players[0].library.len(),
        11,
        "reach-guard: library must have exactly 11 cards (10 revealed + 1 unrevealed padding)"
    );
    assert_eq!(
        runner.state().players[0].library[10],
        padding,
        "reach-guard: unrevealed padding must sit at index 10 (bottom)"
    );

    let commit_face = build_face(
        "Commit",
        vec![CoreType::Instant],
        vec![],
        ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 3,
        },
        COMMIT,
    );
    let memory_face = build_face(
        "Memory",
        vec![CoreType::Sorcery],
        vec![],
        ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 4,
        },
        MEMORY,
    );
    attach_back_face(
        &mut runner,
        commit_memory,
        &commit_face,
        &memory_face,
        LayoutKind::Split,
    );

    let bonecrusher_face = build_face(
        "Bonecrusher Giant",
        vec![CoreType::Creature],
        vec!["Giant"],
        ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        },
        BONECRUSHER_GIANT,
    );
    let stomp_face = build_face(
        "Stomp",
        vec![CoreType::Instant],
        vec!["Adventure"],
        ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        },
        STOMP,
    );
    attach_back_face(
        &mut runner,
        bonecrusher,
        &bonecrusher_face,
        &stomp_face,
        LayoutKind::Adventure,
    );

    let recovery_face = build_face(
        "Bala Ged Recovery",
        vec![CoreType::Sorcery],
        vec![],
        ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 2,
        },
        BALA_GED_RECOVERY,
    );
    let sanctuary_face = build_face(
        "Bala Ged Sanctuary",
        vec![CoreType::Land],
        vec![],
        ManaCost::NoCost,
        BALA_GED_SANCTUARY,
    );
    attach_back_face(
        &mut runner,
        bala_ged,
        &recovery_face,
        &sanctuary_face,
        LayoutKind::Modal,
    );

    cast_from_hand(&mut runner, atraxa);
    resolve_until_prompt_or_empty_stack(&mut runner);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseFromZoneChoice { .. }
        ),
        "expected ChooseFromZoneChoice, got {:?}",
        runner.state().waiting_for
    );

    let filtered_p0 = filter_state_for_viewer(runner.state(), P0);
    let views_p0 = derive_filtered_views(runner.state(), &filtered_p0, Some(P0));
    let filtered_p1 = filter_state_for_viewer(runner.state(), P1);
    let views_p1 = derive_filtered_views(runner.state(), &filtered_p1, Some(P1));
    let filtered_spec = filter_state_for_unseated_viewer(runner.state());
    let views_spec = derive_filtered_views(runner.state(), &filtered_spec, None);

    assert_eq!(
        views_p0.choice_card_types.len(),
        10,
        "chooser must receive effective card types for all 10 revealed candidates"
    );
    assert_eq!(
        views_p0.choice_card_types.get(&commit_memory),
        Some(&vec![CoreType::Instant, CoreType::Sorcery]),
        "CR 709.4c: split card off stack must project both Instant and Sorcery"
    );
    assert_eq!(
        views_p0.choice_card_types.get(&bonecrusher),
        Some(&vec![CoreType::Creature]),
        "CR 716.4: Adventure card in library must project Creature only"
    );
    assert_eq!(
        views_p0.choice_card_types.get(&bala_ged),
        Some(&vec![CoreType::Sorcery]),
        "CR 712.6a: MDFC in library must project front-face Sorcery only"
    );
    assert_eq!(
        views_p0.choice_card_types.get(&bolt),
        Some(&vec![CoreType::Instant])
    );
    assert_eq!(
        views_p0.choice_card_types.get(&bear),
        Some(&vec![CoreType::Creature])
    );
    assert_eq!(
        views_p0.choice_card_types.get(&divination),
        Some(&vec![CoreType::Sorcery])
    );
    assert!(
        !views_p0.choice_card_types.contains_key(&padding),
        "unrevealed bottom card at index 10 must not appear in choice_card_types"
    );

    assert!(
        views_p1.choice_card_types.is_empty(),
        "opponent must not receive chooser-only choice_card_types"
    );
    assert!(
        !serde_json::to_string(&views_p1)
            .expect("serialize P1 derived views")
            .contains("choice_card_types"),
        "empty choice_card_types must be omitted from opponent wire JSON"
    );
    assert!(
        views_spec.choice_card_types.is_empty(),
        "unseated spectator must not receive chooser-only choice_card_types"
    );
    assert!(
        !serde_json::to_string(&views_spec)
            .expect("serialize spectator derived views")
            .contains("choice_card_types"),
        "empty choice_card_types must be omitted from spectator wire JSON"
    );

    // Completing the choice clears choice_card_types back to empty.
    runner
        .act(GameAction::SelectCards {
            cards: vec![commit_memory, bolt],
        })
        .expect("complete Atraxa choice");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let filtered_after = filter_state_for_viewer(runner.state(), P0);
    let views_after = derive_filtered_views(runner.state(), &filtered_after, Some(P0));
    assert!(
        views_after.choice_card_types.is_empty(),
        "choice_card_types must be empty after leaving ChooseFromZoneChoice"
    );
}

// ---------------------------------------------------------------------------
// V7: Census retirement & committed fixture freshness for Atraxa, Grand Unifier
// ---------------------------------------------------------------------------

#[test]
fn atraxa_confirmed_misparse_row_is_retired_and_fixture_is_clean() {
    assert_eq!(
        ConfirmedMisparses::committed().class_of("atraxa, grand unifier"),
        None,
        "Atraxa, Grand Unifier must be removed from confirmed-misparses.toml"
    );

    let db = shared_card_db().expect("integration card db fixture must be available");
    let face = db
        .get_face_by_name("Atraxa, Grand Unifier")
        .expect("Atraxa, Grand Unifier must exist in shared_card_db");
    assert_eq!(
        face.metadata.confirmed_misparse, None,
        "committed fixture face must no longer carry confirmed_misparse"
    );
    let gaps = card_face_gaps(face);
    assert!(
        gaps.is_empty(),
        "Atraxa, Grand Unifier must have zero card_face_gaps; got {gaps:?}"
    );

    let execute = face
        .triggers
        .first()
        .and_then(|t| t.execute.as_ref())
        .expect("Atraxa fixture ETB trigger must have execute");
    let choose = execute
        .sub_ability
        .as_ref()
        .expect("RevealTop must chain to ChooseFromZone");
    assert!(
        matches!(
            &*choose.effect,
            Effect::ChooseFromZone {
                candidate_source: ZoneChoiceCandidateSource::Tracked,
                up_to: true,
                constraint: Some(ChooseFromZoneConstraint::DistinctCardTypes { categories }),
                ..
            } if categories.len() == 9
        ),
        "fixture ChooseFromZone must use Tracked + 9 DistinctCardTypes; got {:?}",
        choose.effect
    );
    let bottom = choose
        .sub_ability
        .as_ref()
        .and_then(|d| d.sub_ability.as_ref())
        .expect("ChangeZone(Library→Hand) must chain to ChangeZoneAll(Bottom)");
    assert!(
        matches!(
            &*bottom.effect,
            Effect::ChangeZoneAll {
                origin: Some(Zone::Library),
                destination: Zone::Library,
                target: TargetFilter::LastRevealed,
                library_position: Some(LibraryPosition::Bottom),
                random_order: true,
                ..
            }
        ),
        "fixture remainder must be ChangeZoneAll(Library→Library, LastRevealed, Bottom, random_order: true); got {:?}",
        bottom.effect
    );
}
