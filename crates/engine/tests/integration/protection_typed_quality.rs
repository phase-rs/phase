//! Protection from a typed object quality: "protection from snow" lowers;
//! "protection from non-Spirit creatures", "protection from legendary
//! creatures", and a positive subtype such as "protection from God creatures"
//! stay fenced (raw).
//!
//! CR 702.16a: protection from a quality is protection from every object with
//! that quality. CR 702.16f: a creature with protection from a quality can't be
//! blocked by creatures with it; CR 702.16b: it can't be the target of spells or
//! abilities from sources with it. "Protection from snow" used to stay the
//! parser's raw `ProtectionTarget::CardType(<text>)` catch-all, which the
//! matcher cannot read, so the card protected nothing; it now lowers to a typed
//! `ProtectionTarget::Filter` the matcher reads from the protection source.
//!
//! The fenced qualities are decided from the protection source's type line,
//! which a source in a hidden zone with no exit last-known information does not
//! have; a subtype is the worse case because a continuous effect (Changeling
//! plus Maskwood Nexus) can give a hidden-zone card the type and the live read
//! then honours it. They keep the raw quality, so coverage flags them instead of
//! claiming a protection the matcher cannot evaluate. The same fence keeps a
//! GRANTED "non-Human creatures" quality raw.
//!
//! The Ronom Hulk witnesses drive the public actions of printed cards from the
//! committed card fixture (`add_real_card`). Declared attackers and the engine's
//! `DeclareBlockers` prompt (actor and options asserted) prove the blocking
//! exclusion (CR 702.16f): an illegal block is refused, a legal one is accepted.
//! A combat-damage witness proves the damage prevention (CR 702.16e), and a
//! control run with the same cards against an unprotected creature proves each
//! exclusion comes from the protection, not from the other card. A Goblin
//! Rimerunner witness activates a printed Snow creature's targeting ability and
//! reads the engine's target-selection prompt: the snow source may target an
//! ordinary creature and may not target Ronom Hulk (CR 702.16b), and resolving
//! the ability on the ordinary creature applies the restriction. A departed
//! Footlight Fiend witness makes its source snow through Rimefeather Owl, then
//! checks its dies-trigger target prompt and damage through public actions.
//! The Changeling-token witness creates the token through a phase trigger and
//! resolves Unnatural Selection's activation before inspecting its layered types.

use engine::game::object_reads::Reader;
use std::collections::HashMap;

use engine::database::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ContinuousModification, TargetFilter, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::Supertype;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// The prompt the defending player gets after an attack: which of their
/// creatures the engine offers as a blocker for which attacker.
fn block_options(runner: &GameRunner, defender: PlayerId) -> HashMap<ObjectId, Vec<ObjectId>> {
    let WaitingFor::DeclareBlockers {
        player,
        valid_block_targets,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the attack must open the declare-blockers prompt, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, defender, "the defending player declares blockers");
    valid_block_targets
}

/// Nothing is left on the stack and a player has priority: the scenario ran to a boundary and is not suspended mid-way.
fn assert_settled(runner: &GameRunner) {
    assert!(
        runner.state().stack.is_empty(),
        "the stack must be empty, got {:?}",
        runner.state().stack
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the game must be waiting for priority, got {}",
        runner.waiting_for_kind()
    );
}

/// Attack P1 with `attacker_name` (P0's creature on the battlefield) while P1
/// holds `blockers`, and return, for each blocker in order, whether the engine
/// offered it as a blocker of the attacker.
fn who_may_block(
    attacker_name: &str,
    blockers: &[&str],
) -> (Vec<bool>, GameRunner, ObjectId, Vec<ObjectId>) {
    let Some(db) = shared_card_db() else {
        panic!("the committed integration card fixture is required");
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(P0, attacker_name, Zone::Battlefield, db);
    let blocker_ids: Vec<ObjectId> = blockers
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Battlefield, db))
        .collect();
    let mut runner = scenario.build();
    // CR 702.73a + CR 205.3m: Changeling grants every creature type.
    // GameScenario skips deck hydration, so seed its registry from the fixture DB.
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    runner.state_mut().layers_dirty.mark_full();
    assert_settled(&runner);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("P0 declares the attack");
    // CR 508.2 + CR 117.3a: players pass priority in the declare-attackers step
    // before the declare-blockers step begins.
    for _ in 0..4 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("a player passes priority in the declare-attackers step");
    }
    let options = block_options(&runner, P1);
    let may_block = blocker_ids
        .iter()
        .map(|blocker| {
            options
                .get(blocker)
                .is_some_and(|attackers| attackers.contains(&attacker))
        })
        .collect();
    (may_block, runner, attacker, blocker_ids)
}

/// Run the witness: the unprotected `control` attacker may be blocked by every
/// listed creature (so no exclusion below is the blocker's own restriction),
/// and the protected attacker may be blocked exactly by those marked `true`.
/// An excluded blocker's declaration is refused and leaves the prompt open; a
/// permitted one is accepted and the combat settles.
fn assert_protection_from_blockers(protected: &str, control: &str, blockers: &[(&str, bool)]) {
    let names: Vec<&str> = blockers.iter().map(|(name, _)| *name).collect();

    let (control_options, mut control_runner, control_attacker, control_blockers) =
        who_may_block(control, &names);
    assert_eq!(
        control_options,
        vec![true; names.len()],
        "reach guard: {control} has no protection, so every listed creature may block it"
    );
    control_runner
        .declare_blockers(&[(control_blockers[0], control_attacker)])
        .expect("an unprotected attacker may be blocked");

    let (options, mut runner, attacker, blocker_ids) = who_may_block(protected, &names);
    let expected: Vec<bool> = blockers.iter().map(|(_, may)| *may).collect();
    assert_eq!(
        options, expected,
        "the engine's block options against {protected} for {names:?}"
    );

    let (allowed, refused): (Vec<_>, Vec<_>) = blockers
        .iter()
        .zip(&blocker_ids)
        .partition(|((_, may), _)| *may);
    assert!(
        !allowed.is_empty() && !refused.is_empty(),
        "each witness has a creature that may block and one that may not"
    );
    let (_, refused_id) = refused[0];
    runner
        .declare_blockers(&[(*refused_id, attacker)])
        .expect_err("protection makes the block illegal (CR 702.16f)");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::DeclareBlockers { .. }
        ),
        "a refused block leaves the declare-blockers prompt open"
    );
    let (_, allowed_id) = allowed[0];
    runner
        .declare_blockers(&[(*allowed_id, attacker)])
        .expect("a creature without the quality may still block");
    runner.combat_damage();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
}

#[test]
fn ronom_hulk_refuses_snow_blockers() {
    // "Protection from snow": a quality that is only a supertype (CR 205.4g).
    assert_protection_from_blockers(
        "Ronom Hulk",
        "Grizzly Bears",
        &[("Goblin Rimerunner", false), ("Grizzly Bears", true)],
    );
}

/// `attacker` (P0) is blocked by `blocker` (P1) and combat damage is dealt; returns the
/// damage marked on the blocker afterwards.
fn damage_marked_on_blocker(attacker_name: &str, blocker_name: &str) -> u32 {
    let (may_block, mut runner, attacker, blockers) = who_may_block(attacker_name, &[blocker_name]);
    assert_eq!(
        may_block,
        vec![true],
        "reach guard: {blocker_name} may block {attacker_name}"
    );
    runner
        .declare_blockers(&[(blockers[0], attacker)])
        .expect("the block is legal");
    runner.combat_damage();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    runner.state().objects[&blockers[0]].damage_marked(Reader::Outside)
}

#[test]
fn ronom_hulk_takes_no_combat_damage_from_a_snow_creature() {
    // CR 702.16e: damage that would be dealt to a permanent by a source with the
    // quality is prevented. Goblin Rimerunner is a printed Snow creature;
    // Grizzly Bears is the control that the same blocker does take damage from
    // a creature without it.
    assert_eq!(
        damage_marked_on_blocker("Grizzly Bears", "Ronom Hulk"),
        2,
        "control: an ordinary 2/2 attacker deals its damage to the blocking Hulk"
    );
    assert_eq!(
        damage_marked_on_blocker("Goblin Rimerunner", "Ronom Hulk"),
        0,
        "protection from snow prevents the snow attacker's combat damage"
    );
}

/// CR 702.16b: an ability whose source has the protected-from quality can't
/// target the protected permanent. Goblin Rimerunner is a printed Snow creature;
/// its "{T}: Target creature can't block this turn." may target Grizzly Bears and
/// may not target Ronom Hulk ("Protection from snow"). Resolving it on the
/// ordinary creature applies the restriction, so the exclusion is the
/// protection's, not a broken ability.
#[test]
fn ronom_hulk_is_not_a_legal_target_for_a_snow_sources_ability() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // `add_real_card` places battlefield creatures as pre-existing permanents
    // (`summoning_sick = false`), so the {T} cost is payable this turn.
    let rimerunner = scenario.add_real_card(P0, "Goblin Rimerunner", Zone::Battlefield, db);
    let hulk = scenario.add_real_card(P1, "Ronom Hulk", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    assert_settled(&runner);

    runner
        .act(GameAction::ActivateAbility {
            source_id: rimerunner,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce the {T} targeting ability");
    let WaitingFor::TargetSelection { target_slots, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected a target-selection prompt, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(target_slots.len(), 1, "the ability has one target slot");
    let legal = &target_slots[0].legal_targets;
    assert!(
        legal.contains(&TargetRef::Object(bears)),
        "control: the snow source may target an ordinary creature, got {legal:?}"
    );
    assert!(
        !legal.contains(&TargetRef::Object(hulk)),
        "CR 702.16b: protection from snow keeps Ronom Hulk from being targeted, got {legal:?}"
    );

    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .expect("Grizzly Bears is a legal target");
    runner.resolve_top();
    assert_settled(&runner);
    // Control: the restriction landed on the chosen target, so the ability
    // itself works and the Hulk's exclusion is the protection's.
    assert!(
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .any(|effect| {
                effect.source_id == rimerunner
                    && effect.affected == TargetFilter::SpecificObject { id: bears }
                    && effect.modifications.iter().any(|modification| {
                        matches!(
                            modification,
                            ContinuousModification::AddStaticMode {
                                mode: StaticMode::CantBlock
                            }
                        )
                    })
            }),
        "control: resolving the ability applies the can't-block restriction to Grizzly Bears"
    );
}

/// CR 113.7a + CR 603.10a + CR 702.16b: Footlight Fiend's "When this creature
/// dies, it deals 1 damage to any target." uses its departed source's qualities.
/// Rimefeather Owl's "Permanents with ice counters on them are snow." changes
/// the battlefield source, not the new graveyard card (CR 400.7 + CR 205.4g).
#[test]
fn ronom_hulk_is_not_a_legal_target_for_a_departed_snow_sources_dies_trigger() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    for make_snow in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let fiend = scenario.add_real_card(P0, "Footlight Fiend", Zone::Battlefield, db);
        let owl = scenario.add_real_card(P0, "Rimefeather Owl", Zone::Battlefield, db);
        let hulk = scenario.add_real_card(P1, "Ronom Hulk", Zone::Battlefield, db);
        let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let bolt = scenario.add_real_card(P0, "Lightning Bolt", Zone::Hand, db);
        let snow_island = scenario.add_real_card(P0, "Snow-Covered Island", Zone::Battlefield, db);
        let forest = scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
        if make_snow {
            // CR 107.4h: the blue unit from a snow source pays {S}; green pays {1}.
            scenario.with_mana_pool(
                P0,
                vec![
                    ManaUnit::new(ManaType::Blue, snow_island, true, vec![]),
                    ManaUnit::new(ManaType::Green, forest, false, vec![]),
                ],
            );
        }
        let mut runner = scenario.build();
        if make_snow {
            runner.activate(owl, 0).target_object(fiend).resolve();
            assert_settled(&runner);
            assert_eq!(
                runner.state().objects[&fiend]
                    .counters(Reader::Outside)
                    .get(&CounterType::Generic("ice".into())),
                Some(&1),
                "Owl's real activation must put an ice counter on Fiend"
            );
        }
        let object = &runner.state().objects[&fiend];
        assert!(!object.base_card_types.supertypes.contains(&Supertype::Snow));
        assert_eq!(
            object.card_types.supertypes.contains(&Supertype::Snow),
            make_snow,
            "only Owl's continuous effect makes the battlefield Fiend snow"
        );
        let incarnation = object.incarnation;
        runner.state_mut().players[P0.0 as usize]
            .mana_pool
            .add(ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]));
        runner.cast(bolt).target_object(fiend).commit();
        for _ in 0..24 {
            match runner.state().waiting_for {
                WaitingFor::TriggerTargetSelection { .. } => break,
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority until Bolt kills Fiend");
                }
                ref other => panic!("unexpected prompt before the dies trigger: {other:?}"),
            }
        }
        let WaitingFor::TriggerTargetSelection {
            player,
            source_id,
            target_slots,
            ..
        } = runner.state().waiting_for.clone()
        else {
            panic!("Fiend's dies trigger must ask for a target");
        };
        assert_eq!(player, P0);
        assert_eq!(source_id, Some(fiend));
        assert_eq!(target_slots.len(), 1);
        let departed = &runner.state().objects[&fiend];
        assert_eq!(departed.zone, Zone::Graveyard);
        assert_ne!(departed.incarnation, incarnation);
        assert!(!departed.card_types.supertypes.contains(&Supertype::Snow));
        let exit = &runner.state().lki_by_incarnation[&fiend][&incarnation];
        assert_eq!(exit.supertypes.contains(&Supertype::Snow), make_snow);
        let legal = &target_slots[0].legal_targets;
        assert!(
            legal.contains(&TargetRef::Object(bears)),
            "reach guard: the dies trigger can target Grizzly Bears: {legal:?}"
        );
        assert_eq!(
            legal.contains(&TargetRef::Object(hulk)),
            !make_snow,
            "CR 113.7a + CR 702.16b: the departed snow source cannot target Hulk: {legal:?}"
        );
        if make_snow {
            assert!(
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(hulk)),
                    })
                    .is_err(),
                "the engine must reject the protected target"
            );
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::TriggerTargetSelection { .. }
            ));
        }
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(if make_snow { bears } else { hulk })),
            })
            .expect("choose a legal target for Fiend's dies trigger");
        for _ in 0..24 {
            match runner.state().waiting_for {
                WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
                WaitingFor::Priority { .. } => {
                    runner
                        .act(GameAction::PassPriority)
                        .expect("pass priority to resolve Fiend's damage");
                }
                ref other => panic!("unexpected prompt resolving the dies trigger: {other:?}"),
            }
        }
        assert_settled(&runner);
        assert_eq!(
            runner.state().objects[&bears].damage_marked(Reader::Outside),
            if make_snow { 1 } else { 0 }
        );
        assert_eq!(
            runner.state().objects[&hulk].damage_marked(Reader::Outside),
            if make_snow { 0 } else { 1 }
        );
    }
}

/// The Black Market Connections "Hire a Mercenary" token (3/2 colorless
/// Shapeshifter with changeling) created through the printed phase trigger's
/// real mode choice (CR 603.1 + CR 603.3c). Returns the settled runner (P0
/// priority in the precombat main) and the token.
///
/// Unnatural Selection sits on the battlefield under P0 so the token can be
/// given a new creature type.
fn hire_mercenary(db: &CardDatabase) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Draw);
    scenario.with_library_top(
        P0,
        &[
            "Synthetic Library Filler 1",
            "Synthetic Library Filler 2",
            "Synthetic Library Filler 3",
            "Synthetic Library Filler 4",
        ],
    );
    scenario.with_library_top(
        P1,
        &[
            "Synthetic Library Filler 1",
            "Synthetic Library Filler 2",
            "Synthetic Library Filler 3",
            "Synthetic Library Filler 4",
        ],
    );
    scenario.add_real_card(P0, "Black Market Connections", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Unnatural Selection", Zone::Battlefield, db);
    let mut runner = scenario.build();
    // CR 702.73a + CR 205.3m: GameScenario skips deck hydration, so seed the
    // creature-type registry the Changeling expansion reads.
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    runner.state_mut().layers_dirty.mark_full();

    let mut modes_chosen = 0;
    for _ in 0..80 {
        if modes_chosen == 1
            && runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            && mercenary_token(&runner).is_some()
        {
            let token = mercenary_token(&runner).expect("the Mercenary token entered");
            return (runner, token);
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::AbilityModeChoice { .. } => {
                runner
                    .act(GameAction::SelectModes { indices: vec![2] })
                    .expect("choose Hire a Mercenary");
                modes_chosen += 1;
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order the triggers");
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget { target: None })
                    .expect("decline the optional trigger target");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: false })
                    .expect("decline the optional effect");
            }
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("a player passes priority");
            }
            other => panic!("unexpected prompt during the phase trigger: {other:?}"),
        }
    }
    panic!("Black Market Connections' mode never resolved");
}

fn mercenary_token(runner: &GameRunner) -> Option<ObjectId> {
    runner
        .state()
        .objects
        .values()
        .find(|object| {
            object.is_token
                && object.zone == Zone::Battlefield
                && object.name == "Shapeshifter Token"
        })
        .map(|object| object.id)
}

fn object_named(runner: &GameRunner, name: &str) -> ObjectId {
    runner
        .state()
        .objects
        .values()
        .find(|object| object.name == name && object.zone == Zone::Battlefield)
        .map(|object| object.id)
        .unwrap_or_else(|| panic!("{name} must be on the battlefield"))
}

fn assert_changeling_god(runner: &GameRunner, token: ObjectId) {
    let object = &runner.state().objects[&token];
    assert!(
        object.has_keyword(&Keyword::Changeling),
        "the Mercenary token carries Changeling"
    );
    assert_eq!(object.power(Reader::Outside), Some(3), "printed 3/2");
    assert_eq!(object.toughness(Reader::Outside), Some(2), "printed 3/2");
    assert!(
        object
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == "Shapeshifter"),
        "printed Shapeshifter: {:?}",
        object.card_types.subtypes
    );
    assert!(
        object
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == "God"),
        "CR 702.73a: a Changeling is every creature type, so a God: {:?}",
        object.card_types.subtypes
    );
}

/// CR 702.73a + CR 604.3 + CR 613.3: a Changeling TOKEN must carry the same
/// characteristic-defining "every creature type" ability a printed card does.
/// Without it the keyword-only fixup re-expands every creature type after the
/// layer pass, so Unnatural Selection's "becomes a Bear" never sticks.
#[test]
fn changeling_token_stays_a_bear_after_unnatural_selection() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let (mut runner, token) = hire_mercenary(db);
    engine::game::layers::evaluate_layers(runner.state_mut());
    assert_changeling_god(&runner, token);

    // CR 205.1a + CR 613.3: the printed Unnatural Selection replaces the
    // creature types defined by Changeling without removing the ability.
    runner.state_mut().players[P0.0 as usize]
        .mana_pool
        .add(ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        ));
    let selection = object_named(&runner, "Unnatural Selection");
    runner
        .activate(selection, 0)
        .target_object(token)
        .choose_option("Bear")
        .resolve();
    assert_settled(&runner);
    engine::game::layers::evaluate_layers(runner.state_mut());

    let object = &runner.state().objects[&token];
    assert!(
        object.has_keyword(&Keyword::Changeling),
        "CR 205.1a: the type change does not remove the ability"
    );
    assert_eq!(
        object.card_types.subtypes,
        ["Bear"],
        "the layer-4 type change must replace the CDA's types, not add to them"
    );
    assert!(
        !object
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == "God"),
        "the Bear is no longer a God: {:?}",
        object.card_types.subtypes
    );
    assert_eq!(
        object.power(Reader::Outside),
        Some(3),
        "the Bear keeps the printed P/T"
    );
    assert_eq!(
        object.toughness(Reader::Outside),
        Some(2),
        "the Bear keeps the printed P/T"
    );
}
