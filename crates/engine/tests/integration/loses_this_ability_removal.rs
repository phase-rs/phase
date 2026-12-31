//! "<object> loses this ability" removes exactly that one printed activated
//! ability, permanently, from exactly that one object.
//!
//! CR 613.1f: layer 6 applies ability-removing effects.
//! CR 611.2a: neither printed text states a duration, so the continuous effect
//!            lasts until the end of the game (`Duration::Permanent`).
//! CR 113.7a: the activated ability that removes itself still finishes
//!            resolving — "once activated or triggered, an ability exists on
//!            the stack independently of its source", so the Aura animation and
//!            attach run.
//! CR 611.2c: the set of objects a resolution-created continuous effect affects
//!            is fixed when it begins, so a second copy of the same card that
//!            did not activate keeps its ability.
//!
//! Calming Licid and Nurturing Licid drive the file, with the printed cards that
//! grant their abilities.
//!
//! * **Calming Licid** — verbatim Oracle text: "{W}, {T}: This creature loses
//!   this ability and becomes an Aura enchantment with enchant creature. …" The
//!   clause is already its own sentence, so the real card
//!   exercises the new modification today — including CR 116.2c's "You may pay
//!   {W} to end this effect", which with a `Permanent` duration is the only way
//!   the loss ever ends.
//!
//! Flanking Licid prints the same predicate, but its clause also states a
//! type-set exclusion the animation grammar cannot perform ("… that reads
//! \"Enchanted creature gains flanking\" instead of a creature"), so it gets no
//! removal. Covered by `flanking_licid_type_exclusion_gets_no_removal` in
//! `parser/oracle_effect/tests.rs`.

use crate::support::shared_card_db;
use engine::ai_support::legal_actions_for_viewer;
use engine::game::game_object::AttachTarget;
use engine::game::mana_abilities::is_mana_ability;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{
    AbilityDefinition, AbilityUseTally, ContinuousModification, Duration, Effect, TargetFilter,
    TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{
    AbilityResolutionKey, CastPaymentMode, GameState, PersistedGameState, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolution::RESOLUTION_STATE_WIRE_VERSION;
use engine::types::zones::Zone;

/// Verbatim Oracle text.
const CALMING_LICID: &str = "{W}, {T}: This creature loses this ability and becomes an Aura \
enchantment with enchant creature. Attach it to target creature. You may pay {W} to end this \
effect.\nEnchanted creature can't attack.";

/// Nurturing Licid's verbatim Oracle text — the one corpus producer that prints
/// a SECOND activated ability, so its removal renumbers a surviving sibling.
const NURTURING_LICID: &str = "{G}, {T}: This creature loses this ability and becomes an Aura \
enchantment with enchant creature. Attach it to target creature. You may pay {G} to end this \
effect.\n{G}: Regenerate enchanted creature.";

fn mana(color: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect()
}

/// The index of `source`'s one costed activated ability, or `None` when it has
/// none left.
fn costed_ability(runner: &GameRunner, source: ObjectId) -> Option<usize> {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|a| a.cost.is_some())
}

/// Is activating `source`'s ability `index` offered on the production legality
/// surface the AI and the client both read?
fn activation_is_legal(runner: &GameRunner, source: ObjectId, index: usize) -> bool {
    engine::ai_support::legal_actions(runner.state())
        .iter()
        .any(|action| {
            matches!(
                action,
                GameAction::ActivateAbility {
                    source_id,
                    ability_index,
                    ..
                } if *source_id == source && *ability_index == index
            )
        })
}

/// Verbatim Calming Licid. The Licid's cost taps it, so legality
/// alone cannot discriminate here; the assertion is on the post-layer ability
/// set the activation pipeline produced, paired with the animation reach-guard
/// and the second-copy hostile fixture.
#[test]
fn calming_licid_loses_its_own_ability_when_it_becomes_an_aura() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::White, 4));
    let licid = scenario
        .add_creature_from_oracle(P0, "Calming Licid", 1, 1, CALMING_LICID)
        .id();
    let other_licid = scenario
        .add_creature_from_oracle(P0, "Calming Licid", 1, 1, CALMING_LICID)
        .id();
    let host = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();

    let index = costed_ability(&runner, licid).expect("the printed {W}, {T} ability");
    let outcome = runner
        .activate(licid, index)
        .target_objects(&[host])
        .resolve();

    // Reach-guard: the rest of the clause ran (CR 113.7a) — the Licid is an
    // Aura enchantment now, so the assertion below is not reading an object the
    // effect never touched.
    let animated = &outcome.state().objects[&licid];
    assert!(
        animated
            .card_types
            .core_types
            .contains(&CoreType::Enchantment)
            && animated.card_types.subtypes.iter().any(|s| s == "Aura"),
        "reach: the animation applied, got {:?}",
        animated.card_types
    );
    // CR 613.1f: its own activated ability is gone.
    assert!(
        animated.abilities.is_empty(),
        "the Licid must lose its activated ability, got {:?}",
        animated.abilities
    );
    assert_eq!(
        animated.static_definitions.len(),
        1,
        "RemoveSourceAbility must not behave like RemoveAllAbilities: \"Enchanted creature \
         can't attack\" stays, got {:?}",
        animated.static_definitions
    );
    // CR 611.2c: the other Licid, which did not activate, keeps its ability.
    assert_eq!(
        outcome.state().objects[&other_licid].abilities.len(),
        1,
        "the removal is bound to the one object the effect named"
    );
    drop(outcome);

    // CR 116.2c: "You may pay {W} to end this effect" is a special action the
    // controller may take any time they have priority — and with the installed
    // effect now `Duration::Permanent` (CR 611.2a) it is the ONLY way the loss
    // ever ends. Taken through the production legality surface, never
    // hand-constructed, so a missing enumeration entry fails here.
    let offered: Vec<GameAction> = legal_actions_for_viewer(runner.state(), P0)
        .0
        .into_iter()
        .filter(|action| matches!(action, GameAction::EndContinuousEffect { .. }))
        .collect();
    assert_eq!(
        offered.len(),
        1,
        "CR 116.2c: exactly one pay-to-end permission must be offered, got {offered:?}"
    );
    runner
        .act(offered[0].clone())
        .expect("the offered pay-to-end special action must be legal");
    assert_eq!(
        costed_ability(&runner, licid),
        Some(0),
        "CR 116.2c: ending the effect restores the removed activated ability"
    );
    // Reach-guard on the same action: the animation it shared the effect with
    // also ended, so the restoration is the whole effect expiring rather than
    // the removal alone being special-cased.
    assert!(
        !runner.state().objects[&licid]
            .card_types
            .core_types
            .contains(&CoreType::Enchantment),
        "reach: the pay-to-end action ended the whole continuous effect"
    );
}

/// CR 611.2a: the removal states no duration, so it installs a `Duration::Permanent`
/// effect and the loss still holds after the turn's cleanup step (CR 514.2).
///
/// Calming Licid also takes `Permanent` from the animate-then-attach default, so this test does
/// not isolate the "loses this ability" default; `flanking_licid_type_exclusion_gets_no_removal`
/// does.
#[test]
fn calming_licid_ability_loss_outlives_the_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::White, 1));
    let licid = scenario
        .add_creature_from_oracle(P0, "Calming Licid", 2, 2, CALMING_LICID)
        .id();
    let host = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    // `cross_cleanup` declares attackers, so P0 needs a creature that can attack.
    scenario.add_creature(P0, "Grizzly Bears", 2, 2);
    let mut runner = scenario.build();

    let index = costed_ability(&runner, licid).expect("the printed {W}, {T} ability");
    runner
        .activate(licid, index)
        .target_objects(&[host])
        .resolve();
    runner.advance_until_stack_empty();
    assert!(
        costed_ability(&runner, licid).is_none(),
        "reach: the removal applied this turn"
    );
    assert!(
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .any(|tce| {
                matches!(tce.duration, Duration::Permanent)
                    && tce
                        .modifications
                        .iter()
                        .any(|m| matches!(m, ContinuousModification::RemoveSourceAbility { .. }))
            }),
        "CR 611.2a: a removal stating no duration installs a Permanent effect, got {:?}",
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .map(|tce| (tce.duration.clone(), tce.modifications.clone()))
            .collect::<Vec<_>>()
    );

    cross_cleanup(&mut runner);
    let after = &runner.state().objects[&licid];
    assert!(
        after.abilities.is_empty() && after.card_types.core_types.contains(&CoreType::Enchantment),
        "CR 611.2a: the Licid is still an Aura without its ability, got {:?} {:?}",
        after.abilities,
        after.card_types
    );
}

/// CR 602.5b: Nurturing Licid is the one corpus card whose removal RENUMBERS a
/// surviving PRINTED sibling — it prints two activated abilities, and losing
/// slot 0 moves "{G}: Regenerate enchanted creature" from live index 1 to 0.
///
/// The surviving ability must still be activatable at its new index. The
/// restricted-survivor case is
/// `quicksilver_losing_a_gained_licid_ability_keeps_wall_of_roots_budget`.
#[test]
fn nurturing_licid_second_ability_survives_the_renumber() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Green, 4));
    let licid = scenario
        .add_creature_from_oracle(P0, "Nurturing Licid", 1, 1, NURTURING_LICID)
        .id();
    let host = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();

    assert_eq!(
        runner.state().objects[&licid].abilities.len(),
        2,
        "reach: Nurturing Licid prints TWO activated abilities"
    );
    let regenerate_before = runner.state().objects[&licid]
        .abilities
        .iter()
        .position(|a| matches!(a.effect.as_ref(), Effect::Regenerate { .. }))
        .expect("the printed {G}: Regenerate ability");
    assert_eq!(
        regenerate_before, 1,
        "reach: Regenerate starts at live slot 1"
    );
    assert!(activation_is_legal(&runner, licid, regenerate_before));

    let licid_index = runner.state().objects[&licid]
        .abilities
        .iter()
        .position(|a| matches!(a.effect.as_ref(), Effect::GenericEffect { .. }))
        .expect("the printed {G}, {T} animation ability");
    runner
        .activate(licid, licid_index)
        .target_objects(&[host])
        .resolve();
    runner.advance_until_stack_empty();

    let after = &runner.state().objects[&licid];
    assert_eq!(
        after.abilities.len(),
        1,
        "CR 113.10: the animation ability is gone, got {:?}",
        after.abilities
    );
    let regenerate_after = after
        .abilities
        .iter()
        .position(|a| matches!(a.effect.as_ref(), Effect::Regenerate { .. }))
        .expect("Regenerate must survive the removal");
    assert_eq!(
        regenerate_after, 0,
        "reach: the surviving ability actually renumbered to slot 0"
    );
    assert!(
        activation_is_legal(&runner, licid, regenerate_after),
        "CR 602.5b: the renumbered sibling must still be activatable at its new \
         live index"
    );
}

/// Verbatim Oracle text (Prodigal Sorcerer): the creature a Mirrorweave response
/// copies, so the copied slot 0 holds an UNRELATED activated ability.
const PRODIGAL_SORCERER: &str = "{T}: This creature deals 1 damage to any target.";

/// Verbatim Oracle text (Quicksilver Elemental): a resolution-created grant, so
/// the acquired abilities keep the grant's own, earlier, timestamp.
const QUICKSILVER_ELEMENTAL: &str = "{U}: This creature gains all activated abilities of target \
creature until end of turn. (If any of the abilities use that creature's name, use this \
creature's name instead.)\nYou may spend blue mana as though it were mana of any color to pay \
the activation costs of this creature's abilities.";

/// Verbatim Oracle text (Wall of Roots): an acquired ability whose CR 602.5c
/// restriction belongs to that ability alone.
const WALL_OF_ROOTS: &str = "Defender\nPut a -0/-1 counter on this creature: Add {G}. \
Activate only once each turn.";

/// Announce `source`'s ability `index` aimed at `target` and stop with it on
/// the stack, at its controller's priority, so an opponent can respond.
fn activate_onto_stack(runner: &mut GameRunner, source: ObjectId, index: usize, target: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the activation must be accepted");
    for _ in 0..16 {
        match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(target)),
                    })
                    .expect("the attach target must be legal");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("the pool covers the activation cost");
            }
            WaitingFor::Priority { .. } => return,
            other => panic!("unexpected activation prompt {other:?}"),
        }
    }
    panic!("the activation never reached the stack");
}

/// Walk past this turn's cleanup step (CR 514.2) into the next turn.
fn cross_cleanup(runner: &mut GameRunner) {
    let turn_before = runner.state().turn_number;
    runner.advance_to_phase(Phase::DeclareAttackers);
    runner
        .declare_attackers(&[])
        .expect("declaring no attackers is legal");
    runner.advance_to_phase(Phase::Upkeep);
    assert!(
        runner.state().turn_number > turn_before,
        "reach: the fixture crossed the turn boundary (turn {} -> {})",
        turn_before,
        runner.state().turn_number
    );
}

/// Calming Licid with its ability on the stack, an opponent holding `response`,
/// and a host for the attach. Returns `None` when the card fixture is absent.
fn licid_facing_a_response(
    response: &str,
) -> Option<(GameRunner, ObjectId, ObjectId, ObjectId, ObjectId)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::White, 4));
    scenario.with_mana_pool(P1, mana(ManaType::Blue, 6));
    let licid = scenario
        .add_creature_from_oracle(P0, "Calming Licid", 2, 2, CALMING_LICID)
        .id();
    let host = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let sorcerer = scenario
        .add_creature_from_oracle(P1, "Prodigal Sorcerer", 1, 1, PRODIGAL_SORCERER)
        .id();
    let spell = scenario.add_real_card(P1, response, Zone::Hand, db);
    let mut runner = scenario.build();
    let index = costed_ability(&runner, licid).expect("the printed {W}, {T} ability");
    activate_onto_stack(&mut runner, licid, index, host);
    runner
        .act(GameAction::PassPriority)
        .expect("the Licid's controller passes so the opponent can respond");
    Some((runner, licid, host, sorcerer, spell))
}

/// CR 602.2a + CR 113.7a + CR 611.2a: "this ability" is the ability as it was
/// announced. A Turn to Frog response ("Until end of turn, target creature loses
/// all abilities and becomes a blue Frog with base power and toughness 1/1.")
/// empties the Licid's ability list before its ability resolves; the Licid's
/// removal is still bound to its printed ability, so when Frog's effect ends at
/// cleanup (CR 514.2) that ability stays gone while the Licid is still an Aura.
///
/// Revert probe: bind the removal by re-reading `source.abilities` at
/// resolution and the removal binds nothing — the ability returns after
/// cleanup and the final assertion fails.
#[test]
fn calming_licid_stays_without_its_ability_after_a_turn_to_frog_response_ends() {
    let Some((mut runner, licid, host, _sorcerer, frog)) = licid_facing_a_response("Turn to Frog")
    else {
        eprintln!("skipping: card-data fixture not generated");
        return;
    };
    runner.cast(frog).target_object(licid).resolve();
    assert!(
        runner.state().objects[&licid].abilities.is_empty(),
        "reach: Turn to Frog resolved first and emptied the Licid's abilities"
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&licid].attached_to,
        Some(AttachTarget::Object(host)),
        "reach: the Licid ability resolved and attached the Licid"
    );

    cross_cleanup(&mut runner);
    let after = &runner.state().objects[&licid];
    assert!(
        !after.card_types.subtypes.iter().any(|s| s == "Frog"),
        "reach: Turn to Frog's effect ended at cleanup, got {:?}",
        after.card_types
    );
    assert!(
        after.card_types.subtypes.iter().any(|s| s == "Aura"),
        "reach: the Licid's own permanent effect still applies, got {:?}",
        after.card_types
    );
    assert!(
        costed_ability(&runner, licid).is_none(),
        "CR 113.7a + CR 611.2a: the Licid's printed ability stays lost after Frog ends, got {:?}",
        runner.state().objects[&licid].abilities
    );
}

/// CR 602.2a + CR 609.3: a Mirrorweave response ("Each other creature becomes a
/// copy of target nonlegendary creature until end of turn.") makes the Licid a
/// Prodigal Sorcerer, so the Licid's live slot 0 holds the Sorcerer's unrelated
/// "{T}: deals 1 damage" ability when the Licid ability resolves. The removal
/// names the Licid's announced ability, so the copied ability survives while
/// Mirrorweave lasts, and the Licid's own ability is gone once it ends.
///
/// Revert probe: bind the removal by re-reading `source.abilities` at
/// resolution and the copied ping is removed instead — both assertions fail.
#[test]
fn calming_licid_under_mirrorweave_removes_its_own_ability_not_the_copied_one() {
    let Some((mut runner, licid, host, sorcerer, weave)) = licid_facing_a_response("Mirrorweave")
    else {
        eprintln!("skipping: card-data fixture not generated");
        return;
    };
    runner.cast(weave).target_object(sorcerer).resolve();
    let is_ping = |a: &AbilityDefinition| matches!(a.effect.as_ref(), Effect::DealDamage { .. });
    assert!(
        runner.state().objects[&licid].abilities.iter().any(is_ping),
        "reach: the Licid became a Prodigal Sorcerer copy, got {:?}",
        runner.state().objects[&licid].abilities
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&licid].attached_to,
        Some(AttachTarget::Object(host)),
        "reach: the Licid ability resolved and attached the Licid"
    );
    assert!(
        runner.state().objects[&licid].abilities.iter().any(is_ping),
        "CR 609.3: the copied creature's ability is not the ability that said \
         \"this ability\", got {:?}",
        runner.state().objects[&licid].abilities
    );

    cross_cleanup(&mut runner);
    assert!(
        !runner.state().objects[&licid].abilities.iter().any(is_ping),
        "reach: Mirrorweave's copy effect ended at cleanup"
    );
    assert!(
        costed_ability(&runner, licid).is_none(),
        "CR 113.10: the Licid's own printed ability is gone once the copy ends, got {:?}",
        runner.state().objects[&licid].abilities
    );
}

/// CR 602.5b + CR 602.5c: Quicksilver Elemental gains Calming Licid's activated
/// ability and then Wall of Roots', so the Licid's sits ahead of Wall's.
/// Activating the Licid ability and letting it resolve removes that slot, and
/// Wall's ability moves down into the slot the activation used. Wall's "Activate
/// only once each turn" belongs to Wall's ability as acquired from Wall
/// (CR 602.5c), so the Licid activation must not count against it: Wall's
/// ability is still activatable once that turn, and only once.
///
/// The grant is resolution-created on purpose. A static grant hosted on the
/// recipient (Necrotic Ooze, Experiment Kraj) re-adds the Licid ability: the
/// recipient becomes an Aura and is attached, so it receives a new timestamp
/// (CR 613.7e). Its static grant follows it (CR 613.7a) and applies after the
/// removal in layer 6 (CR 613.7), so nothing is renumbered.
///
/// Revert probe: key the activation tally by `(ObjectId, live ability_index)`
/// (the pre-`AbilityUsageKey` ledger) and the Licid activation's tally lands on
/// Wall's new slot, so Wall's first activation is refused.
#[test]
fn quicksilver_losing_a_gained_licid_ability_keeps_wall_of_roots_budget() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 2));
    scenario.with_mana_pool(P0, mana(ManaType::White, 2));
    let elemental = scenario
        .add_creature_from_oracle(P0, "Quicksilver Elemental", 3, 4, QUICKSILVER_ELEMENTAL)
        .id();
    let licid = scenario
        .add_creature_from_oracle(P1, "Calming Licid", 2, 2, CALMING_LICID)
        .id();
    let wall = scenario
        .add_creature(P1, "Wall of Roots", 0, 5)
        .from_oracle_text_with_keywords(&["Defender"], WALL_OF_ROOTS)
        .id();
    let host = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();

    let position = |runner: &GameRunner, pred: fn(&Effect) -> bool| {
        runner.state().objects[&elemental]
            .abilities
            .iter()
            .position(|a| pred(a.effect.as_ref()))
    };
    let is_gain: fn(&Effect) -> bool =
        |e| matches!(e, Effect::GainActivatedAbilitiesOfTarget { .. });
    let is_licid: fn(&Effect) -> bool = |e| matches!(e, Effect::GenericEffect { .. });
    let is_wall: fn(&Effect) -> bool = |e| matches!(e, Effect::Mana { .. });

    let gain = position(&runner, is_gain).expect("reach: Quicksilver Elemental's own ability");
    for donor in [licid, wall] {
        runner
            .activate(elemental, gain)
            .target_objects(&[donor])
            .resolve();
        runner.advance_until_stack_empty();
    }
    let licid_index = position(&runner, is_licid).unwrap_or_else(|| {
        panic!(
            "reach: the Elemental gained the Licid ability, got {:?}",
            runner.state().objects[&elemental].abilities
        )
    });
    let wall_before = position(&runner, is_wall).expect("reach: the Elemental gained Wall's");
    assert!(
        licid_index < wall_before,
        "reach: the Licid ability sits ahead of Wall's ({licid_index} vs {wall_before}), so \
         its removal renumbers Wall's"
    );

    runner
        .activate(elemental, licid_index)
        .target_objects(&[host])
        .resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        position(&runner, is_licid),
        None,
        "CR 113.10: the Elemental lost the gained Licid ability"
    );
    let wall_after = position(&runner, is_wall).expect("Wall's ability survives the removal");
    assert_eq!(
        wall_after, licid_index,
        "reach: Wall's ability moved down into the removed slot"
    );

    let green = |runner: &GameRunner| {
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Green)
    };
    let green_before = green(&runner);
    runner
        .act(GameAction::ActivateAbility {
            source_id: elemental,
            ability_index: wall_after,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("CR 602.5c: Wall's once-each-turn ability has not been activated this turn");
    assert_eq!(
        green(&runner),
        green_before + 1,
        "Wall's mana ability resolved and added {{G}}"
    );
    // Reach: the restriction is live, so the success above was its own budget.
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: elemental,
                ability_index: wall_after,
                payment_mode: CastPaymentMode::Auto,
            })
            .is_err(),
        "CR 602.5b: Wall's ability is spent for the turn once activated"
    );
}

/// Verbatim Oracle text (Necrotic Ooze): one acquired instance per creature card
/// in a graveyard, each stamped with that card as its provider.
const NECROTIC_OOZE: &str = "As long as this creature is on the battlefield, it has all \
activated abilities of all creature cards in all graveyards.";

/// CR 113.10b + CR 113.2c: Quicksilver Elemental gains Calming Licid's ability
/// twice from Necrotic Ooze, once per Calming Licid in a graveyard, and losing
/// "this ability" removes both instances while every other ability stays.
#[test]
fn quicksilver_loses_a_licid_ability_gained_from_two_donors_once_for_both() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 1));
    scenario.with_mana_pool(P0, mana(ManaType::White, 1));
    let elemental = scenario
        .add_creature_from_oracle(P0, "Quicksilver Elemental", 3, 4, QUICKSILVER_ELEMENTAL)
        .id();
    let ooze = scenario
        .add_creature_from_oracle(P0, "Necrotic Ooze", 4, 3, NECROTIC_OOZE)
        .id();
    let calming = [P0, P1].map(|owner| {
        scenario
            .add_creature_to_graveyard(owner, "Calming Licid", 2, 2)
            .from_oracle_text(CALMING_LICID)
            .id()
    });
    let nurturing = scenario
        .add_creature_to_graveyard(P1, "Nurturing Licid", 1, 1)
        .from_oracle_text(NURTURING_LICID)
        .id();
    let sorcerer = scenario
        .add_creature_to_graveyard(P1, "Prodigal Sorcerer", 1, 1)
        .from_oracle_text(PRODIGAL_SORCERER)
        .id();
    let mut runner = scenario.build();

    let descriptions = |runner: &GameRunner, card: ObjectId| -> Vec<Option<String>> {
        runner.state().objects[&card]
            .abilities
            .iter()
            .map(|a| a.description.clone())
            .collect()
    };
    let calming_text = descriptions(&runner, calming[0])[0].clone();
    let others: Vec<_> = [nurturing, sorcerer]
        .into_iter()
        .flat_map(|card| descriptions(&runner, card))
        .collect();
    let instances = |runner: &GameRunner, holder: ObjectId, text: &Option<String>| {
        runner.state().objects[&holder]
            .abilities
            .iter()
            .filter(|a| a.description == *text)
            .count()
    };

    let gain = runner.state().objects[&elemental]
        .abilities
        .iter()
        .position(|a| {
            matches!(
                a.effect.as_ref(),
                Effect::GainActivatedAbilitiesOfTarget { .. }
            )
        })
        .expect("reach: Quicksilver Elemental's own ability");
    let gain_text = runner.state().objects[&elemental].abilities[gain]
        .description
        .clone();
    runner
        .activate(elemental, gain)
        .target_objects(&[ooze])
        .resolve();
    runner.advance_until_stack_empty();

    let held = &runner.state().objects[&elemental].abilities;
    let calming_stamps: Vec<_> = held
        .iter()
        .filter(|a| a.description == calming_text)
        .map(|a| a.granting_object)
        .collect();
    assert_eq!(
        calming_stamps.len(),
        2,
        "reach: the Elemental holds both Calming instances, got {held:?}"
    );
    assert_ne!(
        calming_stamps[0], calming_stamps[1],
        "reach: the two instances record different acquisitions"
    );
    let licid_index = held
        .iter()
        .position(|a| a.description == calming_text)
        .expect("reach: a Calming instance on the Elemental");

    let outcome = runner
        .activate(elemental, licid_index)
        .target_objects(&[ooze])
        .resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. })
            && outcome.state().stack.is_empty(),
        "reach: the Licid ability resolved, got {:?}",
        outcome.final_waiting_for()
    );
    assert_eq!(
        runner.state().objects[&elemental].attached_to,
        Some(AttachTarget::Object(ooze)),
        "reach: the Elemental became an Aura attached to the Ooze"
    );
    assert_eq!(
        instances(&runner, elemental, &calming_text),
        0,
        "CR 113.10b: every instance of the named ability is removed, got {:?}",
        runner.state().objects[&elemental].abilities
    );
    for text in others.iter().chain([&gain_text]) {
        assert_eq!(
            instances(&runner, elemental, text),
            1,
            "CR 113.10b: another ability stays ({text:?})"
        );
    }
    assert_eq!(
        instances(&runner, ooze, &calming_text),
        2,
        "CR 113.10: only the ability's own source loses it"
    );
}

/// Verbatim Oracle text (Ashling the Pilgrim): an activated "the third time
/// this ability has resolved this turn" payoff.
const ASHLING_THE_PILGRIM: &str = "{1}{R}: Put a +1/+1 counter on Ashling. If this is the third \
time this ability has resolved this turn, remove all +1/+1 counters from Ashling, and it deals \
that much damage to each creature and each player.";

/// Verbatim Oracle text (Lithoform Engine).
const LITHOFORM_ENGINE: &str = "{2}, {T}: Copy target activated or triggered ability you control. \
You may choose new targets for the copy.\n{3}, {T}: Copy target instant or sorcery spell you \
control. You may choose new targets for the copy.\n{4}, {T}: Copy target permanent spell you \
control. (The copy becomes a token.)";

fn plus_one_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner
        .state()
        .objects
        .get(&id)
        .and_then(|o| {
            o.counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
        })
        .unwrap_or(0)
}

fn ability_position(
    runner: &GameRunner,
    holder: ObjectId,
    pred: fn(&Effect) -> bool,
) -> Option<usize> {
    runner.state().objects[&holder]
        .abilities
        .iter()
        .position(|a| pred(a.effect.as_ref()))
}

fn is_ashlings(effect: &Effect) -> bool {
    matches!(effect, Effect::PutCounter { .. })
}

fn activate_and_resolve(runner: &mut GameRunner, holder: ObjectId, index: usize) {
    runner.activate(holder, index).resolve();
    runner.advance_until_stack_empty();
}

/// (holder's +1/+1 counters, P0 life, P1 life).
fn ashling_board_reading(runner: &GameRunner, holder: ObjectId) -> (u32, i32, i32) {
    (
        plus_one_counters(runner, holder),
        runner.life(P0),
        runner.life(P1),
    )
}

/// Quicksilver Elemental gains Calming Licid's, then Ashling the Pilgrim's
/// abilities; Ashling's resolves twice, optionally the Licid's resolves (removing
/// the slot ahead of Ashling's), then Ashling's resolves a third time.
fn quicksilver_ashling_leg(licid_resolves: bool) -> (u32, i32, i32) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 2));
    scenario.with_mana_pool(P0, mana(ManaType::Red, 6));
    scenario.with_mana_pool(P0, mana(ManaType::White, 4));
    let elemental = scenario
        .add_creature_from_oracle(P0, "Quicksilver Elemental", 3, 4, QUICKSILVER_ELEMENTAL)
        .id();
    let licid = scenario
        .add_creature_from_oracle(P1, "Calming Licid", 2, 2, CALMING_LICID)
        .id();
    let ashling = scenario
        .add_creature(P1, "Ashling the Pilgrim", 1, 1)
        .as_legendary()
        .from_oracle_text(ASHLING_THE_PILGRIM)
        .id();
    let mut runner = scenario.build();
    let gain = ability_position(&runner, elemental, |e| {
        matches!(e, Effect::GainActivatedAbilitiesOfTarget { .. })
    })
    .expect("reach: Quicksilver Elemental's own ability");
    for donor in [licid, ashling] {
        runner
            .activate(elemental, gain)
            .target_objects(&[donor])
            .resolve();
        runner.advance_until_stack_empty();
    }
    for _ in 0..2 {
        let index =
            ability_position(&runner, elemental, is_ashlings).expect("reach: gained Ashling's");
        activate_and_resolve(&mut runner, elemental, index);
    }
    if licid_resolves {
        let is_licid: fn(&Effect) -> bool = |e| matches!(e, Effect::GenericEffect { .. });
        let licid_index =
            ability_position(&runner, elemental, is_licid).expect("reach: gained Licid's");
        let before = ability_position(&runner, elemental, is_ashlings);
        runner
            .activate(elemental, licid_index)
            .target_objects(&[ashling])
            .resolve();
        runner.advance_until_stack_empty();
        assert_eq!(
            ability_position(&runner, elemental, is_licid),
            None,
            "reach: the Elemental lost the gained Licid ability"
        );
        let after = ability_position(&runner, elemental, is_ashlings);
        assert!(
            after < before,
            "reach: Ashling's slot moved down ({before:?} -> {after:?})"
        );
    }
    let index =
        ability_position(&runner, elemental, is_ashlings).expect("Ashling's survives the removal");
    activate_and_resolve(&mut runner, elemental, index);
    ashling_board_reading(&runner, elemental)
}

/// CR 602.2a + CR 613.1f: an activated ability's resolution count belongs to
/// the ability as announced, so removing a gained ability ahead of it in layer 6
/// neither resets nor misattributes its count.
#[test]
fn quicksilver_keeps_ashlings_resolution_count_when_a_gained_licid_ability_is_removed() {
    assert_eq!(
        quicksilver_ashling_leg(false),
        (0, 17, 17),
        "reach: the third resolution fires without a removal"
    );
    assert_eq!(
        quicksilver_ashling_leg(true),
        (0, 17, 17),
        "the third resolution fires after the slot ahead of it is removed"
    );
}

/// Necrotic Ooze holds Ashling the Pilgrim's ability from P1's graveyard;
/// Ashling's resolves twice, optionally Prodigal Sorcerer (lower id) dies so its
/// ability is granted ahead of Ashling's, then Ashling's resolves a third time.
fn necrotic_ooze_insertion_leg(sorcerer_dies: bool) -> (u32, i32, i32) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 6));
    let sorcerer = scenario
        .add_creature_from_oracle(P0, "Prodigal Sorcerer", 1, 1, PRODIGAL_SORCERER)
        .id();
    let ooze = scenario
        .add_creature_from_oracle(P0, "Necrotic Ooze", 4, 3, NECROTIC_OOZE)
        .id();
    scenario
        .add_creature_to_graveyard(P1, "Ashling the Pilgrim", 1, 1)
        .as_legendary()
        .from_oracle_text(ASHLING_THE_PILGRIM);
    let mut runner = scenario.build();
    runner.state_mut().layers_dirty.mark_full();
    engine::game::layers::flush_layers(runner.state_mut());
    for _ in 0..2 {
        let index =
            ability_position(&runner, ooze, is_ashlings).expect("reach: Ooze has Ashling's");
        activate_and_resolve(&mut runner, ooze, index);
    }
    let is_ping: fn(&Effect) -> bool = |e| matches!(e, Effect::DealDamage { .. });
    if sorcerer_dies {
        let before = ability_position(&runner, ooze, is_ashlings);
        let ping =
            ability_position(&runner, sorcerer, is_ping).expect("reach: the Sorcerer's ping");
        runner
            .activate(sorcerer, ping)
            .target_object(sorcerer)
            .resolve();
        runner.advance_until_stack_empty();
        assert!(
            ability_position(&runner, ooze, is_ping).is_some(),
            "reach: the dead Sorcerer's ability is granted to the Ooze"
        );
        let after = ability_position(&runner, ooze, is_ashlings);
        assert!(
            after > before,
            "reach: Ashling's slot moved up ({before:?} -> {after:?})"
        );
    }
    let index = ability_position(&runner, ooze, is_ashlings).expect("Ashling's is still granted");
    activate_and_resolve(&mut runner, ooze, index);
    ashling_board_reading(&runner, ooze)
}

/// CR 602.2a + CR 613.1f: an earlier slot appearing under the holder does not
/// reset an activated ability's resolution count.
#[test]
fn necrotic_ooze_keeps_ashlings_resolution_count_when_an_earlier_provider_arrives() {
    assert_eq!(
        necrotic_ooze_insertion_leg(false),
        (0, 17, 17),
        "reach: the third resolution fires without a new provider"
    );
    assert_eq!(
        necrotic_ooze_insertion_leg(true),
        (0, 17, 17),
        "the third resolution fires after an earlier slot appears"
    );
}

/// CR 113.2c: Necrotic Ooze's two instances of Ashling the Pilgrim's ability,
/// one per graveyard Ashling, count their resolutions apart.
#[test]
fn necrotic_ooze_counts_two_graveyard_ashlings_abilities_apart() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 8));
    let ooze = scenario
        .add_creature_from_oracle(P0, "Necrotic Ooze", 4, 3, NECROTIC_OOZE)
        .id();
    for owner in [P0, P1] {
        scenario
            .add_creature_to_graveyard(owner, "Ashling the Pilgrim", 1, 1)
            .as_legendary()
            .from_oracle_text(ASHLING_THE_PILGRIM);
    }
    let mut runner = scenario.build();
    runner.state_mut().layers_dirty.mark_full();
    engine::game::layers::flush_layers(runner.state_mut());
    let instances: Vec<usize> = runner.state().objects[&ooze]
        .abilities
        .iter()
        .enumerate()
        .filter(|(_, a)| is_ashlings(a.effect.as_ref()))
        .map(|(index, _)| index)
        .collect();
    let [a, b] = instances[..] else {
        panic!("reach: the Ooze holds two Ashling instances, got {instances:?}");
    };
    let held = &runner.state().objects[&ooze].abilities;
    assert_ne!(
        held[a].granting_object, held[b].granting_object,
        "reach: the instances record different providers"
    );
    let usage_key =
        |index| engine::game::restrictions::ability_usage_key(runner.state(), ooze, index);
    assert_ne!(
        usage_key(a),
        usage_key(b),
        "reach: the instances have distinct usage keys"
    );

    for index in [a, a, b] {
        activate_and_resolve(&mut runner, ooze, index);
    }
    assert_eq!(
        ashling_board_reading(&runner, ooze),
        (3, 20, 20),
        "the other instance's first resolution is not the third"
    );
    activate_and_resolve(&mut runner, ooze, a);
    assert_eq!(
        ashling_board_reading(&runner, ooze),
        (0, 16, 16),
        "the first instance's third resolution fires"
    );
}

/// CR 707.10b: a Lithoform Engine copy of Ashling the Pilgrim's ability counts
/// toward that ability's resolutions this turn.
#[test]
fn a_lithoform_copy_counts_toward_ashlings_resolutions() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 6));
    let ashling = scenario
        .add_creature(P0, "Ashling the Pilgrim", 1, 1)
        .as_legendary()
        .from_oracle_text(ASHLING_THE_PILGRIM)
        .id();
    let lithoform = scenario
        .add_artifact_from_oracle(P0, "Lithoform Engine", LITHOFORM_ENGINE)
        .as_legendary()
        .id();
    let mut runner = scenario.build();
    activate_and_resolve(&mut runner, ashling, 0);
    assert_eq!(
        plus_one_counters(&runner, ashling),
        1,
        "reach: first resolution"
    );

    activate_onto_stack(&mut runner, ashling, 0, ashling);
    let original = runner
        .state()
        .stack
        .back()
        .expect("Ashling's on the stack")
        .id;
    let copy = ability_position(&runner, lithoform, |e| {
        matches!(e, Effect::CopySpell { .. })
    })
    .expect("reach: Lithoform Engine's copy ability");
    activate_onto_stack(&mut runner, lithoform, copy, original);
    runner.pass_both_players();
    let ashling_entries = |runner: &GameRunner| {
        runner
            .state()
            .stack
            .iter()
            .filter_map(|entry| entry.ability())
            .filter(|ability| ability.source_id == ashling)
            .count()
    };
    assert_eq!(
        ashling_entries(&runner),
        2,
        "reach: the copy and the original wait on the stack"
    );
    runner.resolve_top();
    assert_eq!(
        plus_one_counters(&runner, ashling),
        2,
        "reach: the copy resolved"
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (17, 17),
        "CR 707.10b: the copy was the second resolution, so the original's is the third"
    );
    assert_eq!(
        runner.state().objects[&ashling].zone,
        Zone::Graveyard,
        "Ashling took 3 damage"
    );
}

/// CR 613.1f: these Licids lose the ability that turned them into Auras, so their
/// lines in the card fixture must carry that removal.
#[test]
fn the_card_fixture_licids_lose_their_own_ability() {
    let db = shared_card_db().expect("integration card fixture");
    for name in [
        "Calming Licid",
        "Convulsing Licid",
        "Corrupting Licid",
        "Dominating Licid",
        "Enraging Licid",
        "Gliding Licid",
        "Leeching Licid",
        "Nurturing Licid",
        "Quickening Licid",
        "Stinging Licid",
        "Tempting Licid",
        "Transmogrifying Licid",
    ] {
        let face = db
            .get_face_by_name(name)
            .unwrap_or_else(|| panic!("{name} is in the fixture"));
        let own_ability_goes = face.abilities.iter().any(|ability| {
            matches!(
                ability.effect.as_ref(),
                Effect::GenericEffect { static_abilities, .. }
                    if static_abilities.iter().any(|granted| {
                        granted.modifications.contains(
                            &ContinuousModification::RemoveSourceAbility {
                                ability_index: Some(0),
                                ability: None,
                            },
                        )
                    })
            )
        });
        assert!(own_ability_goes, "{name}");
    }
}

/// Calming Licid as printed: a 2/2 Licid from its verbatim Oracle text.
fn calming_licid(scenario: &mut GameScenario, owner: PlayerId, zone: Zone) -> ObjectId {
    let mut builder = match zone {
        Zone::Graveyard => scenario.add_creature_to_graveyard(owner, "Calming Licid", 2, 2),
        _ => scenario.add_creature(owner, "Calming Licid", 2, 2),
    };
    builder
        .with_subtypes(vec!["Licid"])
        .from_oracle_text(CALMING_LICID);
    builder.id()
}

fn is_gain(effect: &Effect) -> bool {
    matches!(effect, Effect::GainActivatedAbilitiesOfTarget { .. })
}

fn is_licid(effect: &Effect) -> bool {
    matches!(effect, Effect::GenericEffect { .. })
}

fn licid_instances(runner: &GameRunner, holder: ObjectId) -> usize {
    runner.state().objects[&holder]
        .abilities
        .iter()
        .filter(|a| is_licid(a.effect.as_ref()))
        .count()
}

/// CR 113.10: Quicksilver Elemental loses the Calming Licid ability it gained,
/// and its own printed ability stays.
///
/// Revert probe: drop the `RemoveSourceAbility` apply arm in `layers.rs` and the
/// gained ability stays.
#[test]
fn a_gained_loses_this_ability_removes_the_gained_ability_not_the_recipients_own() {
    let Some(db) = shared_card_db() else {
        eprintln!("skipping: card-data fixture not generated");
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 3));
    scenario.with_mana_pool(P0, mana(ManaType::White, 1));
    let elemental = scenario.add_real_card(P0, "Quicksilver Elemental", Zone::Battlefield, db);
    let licid = calming_licid(&mut scenario, P1, Zone::Battlefield);
    let host = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();

    let own = ability_position(&runner, elemental, is_gain).expect("reach: its own ability");
    runner
        .activate(elemental, own)
        .target_objects(&[licid])
        .resolve();
    runner.advance_until_stack_empty();
    let gained =
        ability_position(&runner, elemental, is_licid).expect("reach: the gained Licid ability");
    assert!(activation_is_legal(&runner, elemental, own));
    assert!(activation_is_legal(&runner, elemental, gained));

    runner
        .activate(elemental, gained)
        .target_objects(&[host])
        .resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        licid_instances(&runner, elemental),
        0,
        "CR 113.10: the gained ability is removed, got {:?}",
        runner.state().objects[&elemental].abilities
    );
    let own_after = ability_position(&runner, elemental, is_gain).expect("its own ability stays");
    assert!(
        activation_is_legal(&runner, elemental, own_after),
        "its own printed ability is still activatable"
    );
}

/// CR 113.10b: Quicksilver Elemental holds Calming Licid's ability twice, from
/// the Licid and re-donated through Experiment Kraj, and loses both.
///
/// Revert probe: compare full definitions in the `RemoveSourceAbility` arm (drop
/// `without_acquisition`) and the other instance survives.
#[test]
fn quicksilver_loses_a_licid_ability_held_directly_and_through_experiment_kraj() {
    let Some(db) = shared_card_db() else {
        eprintln!("skipping: card-data fixture not generated");
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 3));
    scenario.with_mana_pool(P0, mana(ManaType::White, 2));
    let elemental = scenario.add_real_card(P0, "Quicksilver Elemental", Zone::Battlefield, db);
    let kraj = scenario.add_real_card(P0, "Experiment Kraj", Zone::Battlefield, db);
    let licid = calming_licid(&mut scenario, P0, Zone::Battlefield);
    let mut runner = scenario.build();

    let counter = costed_ability(&runner, kraj).expect("reach: Experiment Kraj's {T} ability");
    runner
        .activate(kraj, counter)
        .target_objects(&[licid])
        .resolve();
    runner.advance_until_stack_empty();
    let gain = ability_position(&runner, elemental, is_gain).expect("reach: its own ability");
    for donor in [kraj, licid] {
        runner
            .activate(elemental, gain)
            .target_objects(&[donor])
            .resolve();
        runner.advance_until_stack_empty();
    }
    let held: Vec<_> = runner.state().objects[&elemental]
        .abilities
        .iter()
        .filter(|a| is_licid(a.effect.as_ref()))
        .collect();
    assert_eq!(held.len(), 2, "reach: two acquisitions, got {held:?}");
    assert_ne!(
        (held[0].granting_object, &held[0].grant_chain),
        (held[1].granting_object, &held[1].grant_chain),
        "reach: the instances record different acquisitions"
    );

    let licid_index = ability_position(&runner, elemental, is_licid).expect("reach");
    runner
        .activate(elemental, licid_index)
        .target_objects(&[kraj])
        .resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&elemental].attached_to,
        Some(AttachTarget::Object(kraj)),
        "reach: the Licid ability resolved"
    );
    assert_eq!(
        licid_instances(&runner, elemental),
        0,
        "CR 113.10b: every acquisition of the ability is removed, got {:?}",
        runner.state().objects[&elemental].abilities
    );
}

/// CR 400.2: Quicksilver Elemental loses a Calming Licid ability gained through
/// Necrotic Ooze from a Licid in P1's graveyard; once Elixir of Immortality
/// shuffles that card into P1's library, no view links the removal to it.
///
/// Revert probe: bind the announced ability without `without_acquisition` and
/// the removal names the library card.
#[test]
fn elixir_shuffle_leaves_no_trace_of_the_hidden_licid_in_any_view() {
    let Some(db) = shared_card_db() else {
        eprintln!("skipping: card-data fixture not generated");
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 1));
    scenario.with_mana_pool(P0, mana(ManaType::White, 1));
    scenario.with_mana_pool(P1, mana(ManaType::Colorless, 2));
    let elemental = scenario.add_real_card(P0, "Quicksilver Elemental", Zone::Battlefield, db);
    let ooze = scenario
        .add_creature(P0, "Necrotic Ooze", 4, 3)
        .with_subtypes(vec!["Ooze"])
        .from_oracle_text(NECROTIC_OOZE)
        .id();
    let licid = calming_licid(&mut scenario, P1, Zone::Graveyard);
    let elixir = scenario.add_real_card(P1, "Elixir of Immortality", Zone::Battlefield, db);
    let mut runner = scenario.build();

    let names_licid = |def: &AbilityDefinition| {
        def.granting_object.is_some_and(|r| r.object_id == licid)
            || def.grant_chain.iter().any(|r| r.object_id == licid)
    };
    let gain = ability_position(&runner, elemental, is_gain).expect("reach: its own ability");
    runner
        .activate(elemental, gain)
        .target_objects(&[ooze])
        .resolve();
    runner.advance_until_stack_empty();
    let gained = ability_position(&runner, elemental, is_licid).expect("reach: gained");
    assert!(
        names_licid(&runner.state().objects[&elemental].abilities[gained]),
        "reach: the gained instance records the graveyard Licid, got {:?}",
        runner.state().objects[&elemental].abilities[gained]
    );
    runner
        .activate(elemental, gained)
        .target_objects(&[ooze])
        .resolve();
    runner.advance_until_stack_empty();
    assert_eq!(
        licid_instances(&runner, elemental),
        0,
        "CR 113.10: the gained ability is removed"
    );

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes so P1 may activate");
    let shuffle = costed_ability(&runner, elixir).expect("reach: Elixir's ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: elixir,
            ability_index: shuffle,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 activates Elixir of Immortality");
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&licid].zone,
        Zone::Library,
        "reach: the Licid card is in a hidden zone"
    );
    assert_eq!(
        licid_instances(&runner, elemental),
        0,
        "CR 113.10: the ability stays removed after the shuffle"
    );

    let bound_removals = |state: &GameState| -> Vec<AbilityDefinition> {
        state
            .transient_continuous_effects
            .iter()
            .flat_map(|tce| tce.modifications.iter())
            .filter_map(|m| match m {
                ContinuousModification::RemoveSourceAbility {
                    ability: Some(def), ..
                } => Some((**def).clone()),
                _ => None,
            })
            .collect()
    };
    for (viewer, state) in [
        ("authority", runner.state().clone()),
        ("P1", filter_state_for_viewer(runner.state(), P1)),
        (
            "unseated",
            filter_state_for_viewer(runner.state(), PlayerId(9)),
        ),
    ] {
        let removals = bound_removals(&state);
        assert!(
            !removals.is_empty(),
            "{viewer}: reach: the removal is visible"
        );
        assert!(
            !removals.iter().any(&names_licid),
            "{viewer}: CR 400.2: the removal names the library card, got {removals:?}"
        );
    }
}

/// The save the production writer produces.
fn capture_save(runner: &GameRunner) -> serde_json::Value {
    serde_json::to_value(PersistedGameState::capture(runner.state().clone()))
        .expect("the persisted state serializes")
}

/// `wire` as an earlier writer would have saved it: its one resolution count
/// keyed by `source` and `slot`, under resolution wire `version`.
fn as_slot_keyed_save(
    mut wire: serde_json::Value,
    source: ObjectId,
    slot: usize,
    version: u64,
) -> serde_json::Value {
    let counts = wire["state"]["ability_resolutions_this_turn"]
        .as_object_mut()
        .expect("the save carries its resolution counts");
    let count = counts.values().next().cloned().expect("one count");
    counts.clear();
    counts.insert(format!("{}_{slot}", source.0), count);
    wire["state"]["resolution_state_version"] = serde_json::Value::from(version);
    wire
}

/// The production restore, with a refusal as its message.
fn restore_save(wire: serde_json::Value) -> Result<GameState, String> {
    serde_json::from_value::<PersistedGameState>(wire)
        .map_err(|error| error.to_string())?
        .into_game_state()
        .map_err(|error| error.to_string())
}

/// CR 602.2a + CR 113.2c: an earlier writer's slot-keyed count of Ashling the
/// Pilgrim's activated ability is refused at load, whether the ability is on
/// Ashling or on the stack, and the current save keeps the count.
///
/// Revert probe: remove the `refuse_legacy_slot_keyed_activated_resolution_counts`
/// call in `ResolutionStateWire::from_value` and the restamped Ashling saves load.
#[test]
fn an_older_writers_slot_keyed_ashling_count_is_refused() {
    let Some(db) = shared_card_db() else {
        eprintln!("skipping: card-data fixture not generated");
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 8));
    scenario.with_mana_pool(P1, mana(ManaType::Blue, 2));
    let ashling = scenario
        .add_creature(P0, "Ashling the Pilgrim", 1, 1)
        .as_legendary()
        .with_subtypes(vec!["Elemental", "Shaman"])
        .from_oracle_text(ASHLING_THE_PILGRIM)
        .id();
    let frog = scenario.add_real_card(P1, "Turn to Frog", Zone::Hand, db);
    let mut runner = scenario.build();
    activate_and_resolve(&mut runner, ashling, 0);
    activate_and_resolve(&mut runner, ashling, 0);

    let save = capture_save(&runner);
    let counts = save["state"]["ability_resolutions_this_turn"]
        .as_object()
        .expect("reach: the save carries its resolution counts");
    assert!(
        counts.len() == 1 && counts.keys().all(|key| key.contains('#')),
        "reach: one count, under an activated key, got {counts:?}"
    );
    assert_eq!(
        save["state"]["resolution_state_version"],
        serde_json::Value::from(RESOLUTION_STATE_WIRE_VERSION),
        "reach: the current writer"
    );

    let mut restored =
        GameRunner::from_state(restore_save(save.clone()).expect("a current save loads"));
    activate_and_resolve(&mut restored, ashling, 0);
    assert_eq!(
        (restored.life(P0), restored.life(P1)),
        (17, 17),
        "control: the third resolution deals 3 damage to each player"
    );

    assert_slot_keyed_refusal(
        as_slot_keyed_save(save, ashling, 0, 32),
        "the ability is on Ashling",
    );

    activate_onto_stack(&mut runner, ashling, 0, ashling);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes so P1 can respond");
    runner.cast(frog).target_object(ashling).commit();
    runner.resolve_top();
    assert!(
        runner.state().objects[&ashling].abilities.is_empty()
            && runner
                .state()
                .stack
                .iter()
                .filter_map(|entry| entry.ability())
                .any(|ability| ability.source_id == ashling),
        "reach: Turn to Frog emptied Ashling's abilities with its third activation on the stack"
    );
    assert_slot_keyed_refusal(
        as_slot_keyed_save(capture_save(&runner), ashling, 0, 32),
        "the ability is on the stack",
    );
}

/// Inflates a committed `.json.gz` save.
fn gunzip_fixture(gz: &[u8]) -> serde_json::Value {
    use std::io::Read;
    let mut json = String::new();
    flate2::read::GzDecoder::new(gz)
        .read_to_string(&mut json)
        .expect("fixture .json.gz must inflate to UTF-8 JSON");
    serde_json::from_str(&json).expect("fixture must be JSON")
}

fn assert_slot_keyed_refusal(wire: serde_json::Value, what: &str) {
    let error = restore_save(wire).map(|_| ()).expect_err(what);
    assert!(
        error.contains("RESTORE_INCOMPATIBLE_SLOT_KEYED_RESOLUTION_COUNT"),
        "{what}: {error}"
    );
}

/// Every `AbilityResolved` tally payload in a serialized value.
fn ability_resolved_tallies(value: &serde_json::Value) -> Vec<serde_json::Value> {
    match value {
        serde_json::Value::Object(fields) => fields
            .iter()
            .flat_map(|(name, field)| {
                let own = (name == "AbilityResolved").then(|| field.clone());
                own.into_iter().chain(ability_resolved_tallies(field))
            })
            .collect(),
        serde_json::Value::Array(items) => {
            items.iter().flat_map(ability_resolved_tallies).collect()
        }
        _ => Vec::new(),
    }
}

/// Saves main wrote at resolution wire version 31, whose ledger journal holds each resolution as `{ source, ability_index }`: Ashling the Pilgrim's count is refused, and Prodigal Sorcerer's games load and play on.
///
/// Revert probe: drop `deserialize_ability_resolved` and the two saves with a resolution fail to decode.
#[test]
fn main_v31_saves_refuse_only_a_slot_keyed_count_an_activated_ability_reads() {
    let [ashling, resolved, unactivated] = [
        &include_bytes!("../fixtures/legacy_saves/256045a2c9/ashling_two_resolutions.json.gz")[..],
        &include_bytes!(
            "../fixtures/legacy_saves/256045a2c9/prodigal_sorcerer_one_resolution.json.gz"
        )[..],
        &include_bytes!(
            "../fixtures/legacy_saves/256045a2c9/prodigal_sorcerer_unactivated.json.gz"
        )[..],
    ]
    .map(gunzip_fixture);
    for (name, wire, counts, journaled) in [
        ("Ashling", &ashling, serde_json::json!({ "1_0": 2 }), 2),
        (
            "Sorcerer resolved",
            &resolved,
            serde_json::json!({ "1_0": 1 }),
            1,
        ),
        (
            "Sorcerer unactivated",
            &unactivated,
            serde_json::Value::Null,
            0,
        ),
    ] {
        let state = &wire["state"];
        assert_eq!(
            state["resolution_state_version"],
            serde_json::Value::from(31),
            "{name}: reach: main's v31 writer"
        );
        assert_eq!(
            state["ability_resolutions_this_turn"], counts,
            "{name}: reach: the slot-keyed counts"
        );
        assert_eq!(
            ability_resolved_tallies(wire),
            vec![serde_json::json!({ "source": 1, "ability_index": 0 }); journaled],
            "{name}: reach: the journaled tallies in the earlier shape"
        );
    }

    assert_slot_keyed_refusal(ashling, "Ashling the Pilgrim's count");

    let sorcerer = ObjectId(1);
    let slot_key = AbilityResolutionKey::Indexed {
        source: sorcerer,
        ability_index: 0,
    };
    let restored = restore_save(resolved).expect("a v31 save with Prodigal Sorcerer's count loads");
    let counts: Vec<_> = restored.ability_resolutions_this_turn.iter().collect();
    assert!(
        matches!(counts[..], [(AbilityResolutionKey::Activated(key), 1)] if key.source == sorcerer),
        "the map's \"1_0\" count moves to the activated ability that resolved: {counts:?}"
    );
    assert_eq!(
        ability_resolved_tallies(&serde_json::to_value(&restored).expect("state serializes")),
        vec![serde_json::json!({ "key": serde_json::to_value(&slot_key).unwrap() })],
        "the journaled tally keeps the slot key"
    );
    let mut resolved = GameRunner::from_state(restored);
    assert_eq!(
        resolved.state().objects[&sorcerer].name,
        "Prodigal Sorcerer",
        "reach: the saved Sorcerer"
    );
    resolved.advance_to_upkeep();
    assert_eq!(
        (
            resolved.state().turn_number,
            resolved.state().objects[&ObjectId(2)].damage_marked(Reader::Outside),
            resolved.state().ability_resolutions_this_turn.len(),
        ),
        (3, 0, 0),
        "the saved turn ends: Grizzly Bears' damage and the count go at cleanup"
    );

    let mut unactivated = GameRunner::from_state(
        restore_save(unactivated).expect("a v31 save with no resolution loads"),
    );
    unactivated
        .activate(sorcerer, 0)
        .target_player(P1)
        .resolve();
    unactivated.advance_until_stack_empty();
    assert_eq!(
        (
            unactivated.life(P1),
            unactivated.state().ability_resolutions_this_turn.len()
        ),
        (19, 1),
        "Prodigal Sorcerer pings P1 and its resolution is counted"
    );
}

/// CR 611.3b: saves the released v0.145.0 engine wrote while Humility hid Ashling the Pilgrim's ability, on Ashling and on a Quicksilver Elemental that gained it, are refused.
#[test]
fn released_v0_145_saves_with_humility_hiding_ashlings_ability_are_refused() {
    for (name, gz, counts) in [
        (
            "Ashling holds the ability",
            &include_bytes!(
                "../fixtures/legacy_saves/v0_145_0/ashling_humility_two_resolutions_two_player.json.gz"
            )[..],
            serde_json::json!({ "1_0": 2 }),
        ),
        (
            "Quicksilver Elemental gained the ability",
            &include_bytes!(
                "../fixtures/legacy_saves/v0_145_0/quicksilver_ashling_humility_two_resolutions_two_player.json.gz"
            )[..],
            serde_json::json!({ "1_0": 1, "1_1": 2 }),
        ),
    ] {
        let wire = gunzip_fixture(gz);
        let state = &wire["state"];
        assert_eq!(
            state["resolution_state_version"],
            serde_json::Value::from(25),
            "{name}: reach: the v0.145.0 writer"
        );
        assert_eq!(
            state["ability_resolutions_this_turn"], counts,
            "{name}: reach: the slot-keyed counts"
        );
        let saved = &state["objects"]["1"];
        assert!(
            saved["abilities"].as_array().is_some_and(Vec::is_empty)
                && saved["base_abilities"]
                    .as_array()
                    .is_some_and(|abilities| !abilities.is_empty()),
            "{name}: reach: Humility emptied the holder's abilities but not its printed ones"
        );
        assert!(
            state["stack"].as_array().is_some_and(Vec::is_empty),
            "{name}: reach: saved with an empty stack"
        );
        assert_slot_keyed_refusal(wire, name);
    }
}

/// CR 611.3b + CR 708.8: a slot-keyed count of a face-down Ashling the Pilgrim's ability is refused, since turning Ashling face up restores the ability.
///
/// Revert probe: check only each object's `abilities` and `base_abilities` for the reader and the save loads.
#[test]
fn a_slot_keyed_count_of_a_face_down_ashling_is_refused() {
    let Some(db) = shared_card_db() else {
        eprintln!("skipping: card-data fixture not generated");
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 8));
    scenario.with_mana_pool(P1, mana(ManaType::Blue, 2));
    let ashling = scenario
        .add_creature(P0, "Ashling the Pilgrim", 1, 1)
        .as_legendary()
        .with_subtypes(vec!["Elemental", "Shaman"])
        .from_oracle_text(ASHLING_THE_PILGRIM)
        .id();
    let conversion = scenario.add_real_card(P1, "Cyber Conversion", Zone::Hand, db);
    let mut runner = scenario.build();
    activate_and_resolve(&mut runner, ashling, 0);
    activate_and_resolve(&mut runner, ashling, 0);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes so P1 can cast");
    runner.cast(conversion).target_object(ashling).commit();
    runner.resolve_top();
    runner.advance_until_stack_empty();

    let obj = &runner.state().objects[&ashling];
    assert!(
        obj.face_down && obj.base_abilities.is_empty() && obj.abilities.is_empty(),
        "reach: CR 708.2a: face-down Ashling has no abilities"
    );
    assert!(
        obj.back_face.as_ref().is_some_and(|face| face
            .abilities
            .iter()
            .any(|ability| ability.reads_ability_use_count(AbilityUseTally::Resolved))),
        "reach: the reader is kept on Ashling's face-up characteristics"
    );
    assert!(runner.state().stack.is_empty(), "reach: the stack is empty");
    assert_eq!(
        runner.state().ability_resolutions_this_turn.len(),
        1,
        "reach: one resolution count"
    );

    let wire = as_slot_keyed_save(capture_save(&runner), ashling, 0, 32);
    assert_eq!(
        wire["state"]["ability_resolutions_this_turn"],
        serde_json::json!({ format!("{}_0", ashling.0): 2 }),
        "reach: the restamped count"
    );
    assert_eq!(
        wire["state"]["resolution_state_version"],
        serde_json::Value::from(32)
    );
    assert_slot_keyed_refusal(wire, "Ashling is face down");
}

/// Verbatim Oracle text (Inner-Flame Igniter); the card is not in the integration fixture.
const INNER_FLAME_IGNITER: &str = "{2}{R}: Creatures you control get +1/+0 until end of turn. If this is the third time this ability has resolved this turn, creatures you control gain first strike until end of turn.";

/// CR 113.7a + CR 704.5d: a slot-keyed count of a token copy of Inner-Flame Igniter that ceased to exist with its third activation on the stack is refused.
///
/// Revert probe: require the count's source in `state.objects` and the save loads.
#[test]
fn a_slot_keyed_count_of_a_token_copy_that_ceased_to_exist_is_refused() {
    let Some(db) = shared_card_db() else {
        eprintln!("skipping: card-data fixture not generated");
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Red, 9));
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 3));
    scenario.with_mana_pool(P1, mana(ManaType::Red, 1));
    let igniter = scenario
        .add_creature(P0, "Inner-Flame Igniter", 2, 2)
        .with_subtypes(vec!["Elemental", "Warrior"])
        .from_oracle_text(INNER_FLAME_IGNITER)
        .id();
    let counterpart = scenario.add_real_card(P0, "Cackling Counterpart", Zone::Hand, db);
    let shock = scenario.add_real_card(P1, "Shock", Zone::Hand, db);
    let mut runner = scenario.build();
    runner.cast(counterpart).target_object(igniter).resolve();
    runner.advance_until_stack_empty();
    let token = runner
        .state()
        .objects
        .values()
        .find(|o| o.is_token && o.zone == Zone::Battlefield)
        .map(|o| o.id)
        .expect("reach: Cackling Counterpart created the token copy");
    activate_and_resolve(&mut runner, token, 0);
    activate_and_resolve(&mut runner, token, 0);
    activate_onto_stack(&mut runner, token, 0, token);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes so P1 can respond");
    runner.cast(shock).target_object(token).commit();
    runner.resolve_top();

    let state = runner.state();
    assert!(
        !state.objects.contains_key(&token),
        "reach: the token ceased to exist"
    );
    assert!(
        state.stack.len() == 1
            && state
                .stack
                .iter()
                .filter_map(|entry| entry.ability())
                .all(|ability| ability.source_id == token),
        "reach: the token's third activation waits on the stack"
    );
    assert!(state.ability_resolutions_this_turn.is_empty());
    assert_eq!(state.departed_ability_resolutions_this_turn.len(), 1);
    assert!(
        state.objects[&igniter]
            .base_abilities
            .iter()
            .any(|ability| ability.reads_ability_use_count(AbilityUseTally::Resolved)),
        "reach: Inner-Flame Igniter prints the reader"
    );

    let mut wire = capture_save(&runner);
    let departed = wire["state"]
        .as_object_mut()
        .unwrap()
        .remove("departed_ability_resolutions_this_turn")
        .unwrap();
    wire["state"]["ability_resolutions_this_turn"] = departed;
    let wire = as_slot_keyed_save(wire, token, 0, 32);
    assert_eq!(
        wire["state"]["ability_resolutions_this_turn"],
        serde_json::json!({ format!("{}_0", token.0): 2 }),
        "reach: the restamped count"
    );
    assert_eq!(
        wire["state"]["resolution_state_version"],
        serde_json::Value::from(32)
    );
    assert_slot_keyed_refusal(wire, "the token copy ceased to exist");

    let first_strike = engine::types::keywords::Keyword::FirstStrike;
    assert!(!runner.state().objects[&igniter].has_keyword(&first_strike));
    runner.resolve_top();
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().objects[&igniter].has_keyword(&first_strike));
}

/// Verbatim Oracle text (A Realm Reborn); the card is not in the integration fixture.
const A_REALM_REBORN: &str =
    "Other permanents you control have \"{T}: Add one mana of any color.\"";

/// CR 613.1f + CR 613.7: Calming Licid losing its printed ability moves the
/// boundary in front of A Realm Reborn's grant down with it.
///
/// Revert probe: delete the `saturating_sub` line in the `RemoveSourceAbility`
/// arm and the activator's boundary stays at 1.
#[test]
fn calming_licid_losing_its_printed_ability_shifts_the_realm_reborn_boundary() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::White, 4));
    scenario.add_enchantment_from_oracle(P0, "A Realm Reborn", A_REALM_REBORN);
    let activator = scenario
        .add_creature_from_oracle(P0, "Calming Licid", 2, 2, CALMING_LICID)
        .id();
    let other = scenario
        .add_creature_from_oracle(P0, "Calming Licid", 2, 2, CALMING_LICID)
        .id();
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    runner.state_mut().layers_dirty.mark_full();
    engine::game::layers::flush_layers(runner.state_mut());
    for id in [activator, other] {
        let obj = &runner.state().objects[&id];
        assert!(
            obj.granted_abilities_from == Some(1)
                && obj.abilities.len() == 2
                && is_licid(obj.abilities[0].effect.as_ref())
                && is_mana_ability(&obj.abilities[1]),
            "reach: the printed Licid ability, then A Realm Reborn's grant, got {:?} from {:?}",
            obj.abilities,
            obj.granted_abilities_from
        );
    }

    runner
        .activate(activator, 0)
        .target_objects(&[bears])
        .resolve();
    runner.advance_until_stack_empty();
    let obj = &runner.state().objects[&activator];
    assert!(
        obj.card_types.subtypes.iter().any(|s| s == "Aura"),
        "reach: the Licid ability resolved, got {:?}",
        obj.card_types
    );
    assert!(
        obj.abilities.len() == 1 && is_mana_ability(&obj.abilities[0]),
        "only A Realm Reborn's grant is left, got {:?}",
        obj.abilities
    );
    assert_eq!(
        obj.granted_abilities_from,
        Some(0),
        "CR 613.1f: the boundary moves down with the removed slot"
    );
    let other = &runner.state().objects[&other];
    assert_eq!(
        (other.granted_abilities_from, other.abilities.len()),
        (Some(1), 2),
        "the other Licid keeps its boundary and both abilities"
    );
}

/// CR 113.10: Phyrexian Rager, which prints no activated ability, loses the Calming
/// Licid ability Grell Philosopher gave it.
///
/// Revert probe: drop the `RemoveSourceAbility` apply arm in `layers.rs` and the
/// Rager keeps the ability.
#[test]
fn a_gained_loses_this_ability_works_on_a_recipient_with_no_printed_abilities() {
    let Some(db) = shared_card_db() else {
        eprintln!("skipping: card-data fixture not generated");
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, mana(ManaType::Blue, 6));
    scenario.with_mana_pool(P0, mana(ManaType::White, 2));
    let coating = scenario.add_real_card(P0, "Liquimetal Coating", Zone::Battlefield, db);
    let rager = scenario.add_real_card(P0, "Phyrexian Rager", Zone::Battlefield, db);
    let grell = scenario.add_real_card(P0, "Grell Philosopher", Zone::Hand, db);
    let licid = scenario
        .add_creature_from_oracle(P1, "Calming Licid", 2, 2, CALMING_LICID)
        .id();
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();

    let coat = costed_ability(&runner, coating).expect("reach: Liquimetal Coating's {T} ability");
    runner
        .activate(coating, coat)
        .target_objects(&[licid])
        .resolve();
    runner.advance_until_stack_empty();
    assert!(
        runner.state().objects[&licid]
            .card_types
            .core_types
            .contains(&CoreType::Artifact),
        "reach: the Licid is an artifact Grell Philosopher can target"
    );

    let card_id = runner.state().objects[&grell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: grell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 casts Grell Philosopher");
    for _ in 0..12 {
        match &runner.state().waiting_for {
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(licid)),
                    })
                    .expect("the Licid is a legal target");
            }
            WaitingFor::ManaPayment { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("the pool covers Grell Philosopher");
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority passes");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    let obj = &runner.state().objects[&rager];
    assert!(
        obj.base_abilities.is_empty() && licid_instances(&runner, rager) == 1,
        "reach: the Rager prints no activated ability and holds the gained Licid ability, got {:?}",
        obj.abilities
    );
    let gained = ability_position(&runner, rager, is_licid).expect("reach: the gained ability");
    assert!(activation_is_legal(&runner, rager, gained));

    runner
        .activate(rager, gained)
        .target_objects(&[bears])
        .resolve();
    runner.advance_until_stack_empty();
    let obj = &runner.state().objects[&rager];
    assert!(
        obj.card_types.core_types.contains(&CoreType::Enchantment)
            && obj.card_types.subtypes.iter().any(|s| s == "Aura"),
        "reach: the Licid ability resolved, got {:?}",
        obj.card_types
    );
    assert!(
        runner
            .state()
            .transient_continuous_effects
            .iter()
            .any(|tce| {
                tce.affected == TargetFilter::SpecificObject { id: rager }
                    && tce
                        .modifications
                        .iter()
                        .any(|m| matches!(m, ContinuousModification::GrantAbility { .. }))
            }),
        "reach: Grell Philosopher's grant to the Rager is still installed"
    );
    assert_eq!(
        licid_instances(&runner, rager),
        0,
        "CR 113.10: the gained ability is lost, got {:?}",
        obj.abilities
    );
    assert_eq!(
        licid_instances(&runner, grell),
        1,
        "CR 113.10: only the ability's own source loses it"
    );
}
