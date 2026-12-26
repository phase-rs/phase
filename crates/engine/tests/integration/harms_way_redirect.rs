//! Harm's Way (#4793) and the "next N damage … is dealt to any target instead"
//! redirection class, driven through the production cast / activation pipeline.
//!
//! Timing (CR 115.1a + CR 601.2c): the "any target" recipient is chosen as the
//! spell is cast; the source is chosen as the effect is created, on resolution
//! (CR 609.7a). Zhalfirin Crusader chooses its recipient on activation
//! (CR 115.1c + CR 602.2b). The "any target" domain (CR 115.4) is enforced at
//! cast time and rechecked on resolution (CR 608.2b).

use engine::game::combat::AttackTarget;
use engine::game::effects::deal_damage;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    AbilityKind, ControllerRef, DamageKindFilter, DamageRedirectTarget, Effect, QuantityExpr,
    ResolvedAbility, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, PersistedGameState, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const HARMS_WAY: &str = "The next 2 damage that a source of your choice would deal to you and/or permanents you control this turn is dealt to any target instead.";
const LIGHTNING_STRIKE: &str = "Lightning Strike deals 3 damage to any target.";
const JADE_MONOLITH: &str = "{1}: The next time a source of your choice would deal damage to target creature this turn, that source deals that damage to you instead.";
const SHIELDED_PASSAGE: &str =
    "Prevent all damage that would be dealt to target creature this turn.";
const ZHALFIRIN_CRUSADER: &str = "Flanking (Whenever a creature without flanking blocks this creature, the blocking creature gets -1/-1 until end of turn.)\n{1}{W}: The next 1 damage that would be dealt to this creature this turn is dealt to any target instead.";
const NOMADS_EN_KOR: &str = "{0}: The next 1 damage that would be dealt to this creature this turn is dealt to target creature you control instead.";

/// A real damage event through the engine's `DealDamage` resolver (secondary
/// seam, labelled): the replacement pipeline is reached from that resolver.
fn deal(
    runner: &mut GameRunner,
    source: ObjectId,
    controller: PlayerId,
    target: TargetRef,
    amount: i32,
) {
    let ability = ResolvedAbility::new(
        Effect::DealDamage {
            amount: QuantityExpr::Fixed { value: amount },
            target: TargetFilter::Any,
            damage_source: None,
            excess: None,
        },
        vec![target],
        source,
        controller,
    );
    let mut events = Vec::<GameEvent>::new();
    deal_damage::resolve(runner.state_mut(), &ability, &mut events)
        .expect("the damage event resolves");
}

fn damage_marked(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id].damage_marked(Reader::Outside)
}

/// Make an object an artifact creature in both its current and base types, so a
/// layer pass cannot restore or remove a type behind the test's back.
fn make_artifact_creature(runner: &mut GameRunner, id: ObjectId) {
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types.push(CoreType::Artifact);
    obj.base_card_types.core_types.push(CoreType::Artifact);
}

/// Strip the Creature type from both the current and base types.
fn strip_creature(state: &mut engine::types::game_state::GameState, id: ObjectId) {
    let obj = state.objects.get_mut(&id).unwrap();
    obj.card_types
        .core_types
        .retain(|t| *t != CoreType::Creature);
    obj.base_card_types
        .core_types
        .retain(|t| *t != CoreType::Creature);
}

/// Resolve Harm's Way (already cast with its target) to its CR 609.7a source
/// choice and pick `source`.
fn choose_source(runner: &mut GameRunner, outcome_wait: &WaitingFor, source: ObjectId) {
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = outcome_wait
    else {
        panic!("Harm's Way must stop at its CR 609.7a source choice, got {outcome_wait:?}");
    };
    assert_eq!(*player, P0);
    assert!(
        options.contains(&source),
        "the chosen source must be offered: {options:?}"
    );
    runner
        .act(GameAction::ChooseDamageSource { source })
        .expect("the selected source binds the pending redirection");
}

/// T1 — CR 614.9 + CR 609.7a + CR 115.1a: in real combat, the 2-damage budget
/// splits the chosen attacker's 3 (2 → the chosen player, 1 stays on P0), and the
/// unchosen attacker is untouched. Reverting the player-recipient latch, the
/// production, or the direct spell route leaves P0 at −5 and P1 at 0.
#[test]
fn harms_way_redirects_two_of_the_chosen_attackers_damage_to_the_chosen_player() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    scenario.with_library_top(P0, &["P0 draw"]);
    scenario.with_library_top(P1, &["P1 draw"]);
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P0, "Harm's Way", true, HARMS_WAY)
        .id();
    let chosen = scenario.add_creature(P1, "Chosen", 3, 3).id();
    let other = scenario.add_creature(P1, "Other", 2, 2).id();
    let mut runner = scenario.build();

    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (chosen, AttackTarget::Player(P0)),
            (other, AttackTarget::Player(P0)),
        ])
        .expect("P1 declares both attackers");
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner.pass_both_players();
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner
            .declare_blockers(&[])
            .expect("P0 declares no blockers");
    }
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes priority to the defending caster");

    let commit = runner.cast(harms_way).target_player(P1).commit();
    // CR 115.1a + CR 601.2c: the "any target" recipient is fixed at cast.
    assert!(
        commit.state().stack.iter().any(|entry| matches!(
            &entry.kind,
            StackEntryKind::Spell { ability: Some(ability), .. }
                if ability.targets.contains(&TargetRef::Player(P1))
        )),
        "Harm's Way's target must be chosen as it is cast"
    );
    let cast = commit.resolve();
    let WaitingFor::DamageSourceChoice { options, .. } = cast.final_waiting_for() else {
        panic!(
            "expected the source choice, got {:?}",
            cast.final_waiting_for()
        );
    };
    assert!(
        options.contains(&other),
        "every source is offered: {options:?}"
    );
    choose_source(&mut runner, cast.final_waiting_for(), chosen);

    let combat = runner.combat_damage();
    assert_eq!(
        combat.life_delta(P0),
        -3,
        "1 leftover from the chosen attacker + 2 from the unchosen attacker"
    );
    assert_eq!(
        combat.life_delta(P1),
        -2,
        "exactly 2 of the chosen attacker's damage is dealt to the chosen player"
    );
    // CR 120.3a + CR 614.9: each loss names the attacker whose damage it is, the
    // redirected part included.
    let mut losses: Vec<(PlayerId, i32, Option<ObjectId>)> = combat
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id,
                amount,
                damage_source,
                ..
            } => Some((*player_id, *amount, damage_source.0)),
            _ => None,
        })
        .collect();
    losses.sort_by_key(|&(player, amount, _)| (player.0, amount));
    assert_eq!(
        losses,
        [
            (P0, -2, Some(other)),
            (P0, -1, Some(chosen)),
            (P1, -2, Some(chosen)),
        ]
    );
}

/// Build the CR 115.4 domain fixture and cast `spell` with no preselected
/// targets, returning the single target slot's legal targets and the fixture ids.
fn any_target_slot(name: &str, text: &str) -> (Vec<TargetRef>, [ObjectId; 4]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .id();
    let land = scenario.add_land_from_oracle(P1, "Probe Land", "").id();
    let artifact = scenario.add_artifact_from_oracle(P1, "Probe Rock", "").id();
    let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
    let walker = scenario
        .add_planeswalker_from_oracle(P1, "Probe Walker", "Jace", 3, "")
        .id();
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::default(),
        })
        .expect("casting reaches target selection");
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "{name} must ask for its target, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1, "{name} declares exactly one target");
    (
        target_slots[0].legal_targets.clone(),
        [land, artifact, bear, walker],
    )
}

/// T1b — CR 115.4 + CR 601.2c: the redirect recipient's legal targets are the
/// "any target" domain — players, creatures and planeswalkers, never a land or a
/// noncreature artifact. Lightning Strike is the sibling guard for the existing
/// `DealDamage` domain. Reverting the role-aware predicate to `DealDamage`-only
/// offers the land and artifact for Harm's Way.
#[test]
fn harms_way_offers_only_the_any_target_domain() {
    for (name, text) in [
        ("Harm's Way", HARMS_WAY),
        ("Lightning Strike", LIGHTNING_STRIKE),
    ] {
        let (legal, [land, artifact, bear, walker]) = any_target_slot(name, text);
        for positive in [
            TargetRef::Player(P0),
            TargetRef::Player(P1),
            TargetRef::Object(bear),
            TargetRef::Object(walker),
        ] {
            assert!(
                legal.contains(&positive),
                "{name}: {positive:?} is a legal 'any target': {legal:?}"
            );
        }
        for negative in [TargetRef::Object(land), TargetRef::Object(artifact)] {
            assert!(
                !legal.contains(&negative),
                "{name}: CR 115.4 — {negative:?} is not a legal 'any target': {legal:?}"
            );
        }
    }
}

/// Scenario with an artifact-creature Golem controlled by P1 and `spell` in P0's
/// hand, at P0's main phase.
fn golem_fixture(name: &str, text: &str) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, true, text)
        .id();
    let golem = scenario.add_creature(P1, "Golem", 3, 3).id();
    let mut runner = scenario.build();
    make_artifact_creature(&mut runner, golem);
    (runner, spell, golem)
}

/// T1c — CR 608.2b + CR 115.4: Harm's Way's only target stops being a creature
/// while it is on the stack. It is no longer an "any target", so the spell doesn't
/// resolve: no source choice, no shield. The paired positive casts at the same
/// unmutated Golem and reaches the source choice. Reverting the resolution
/// domain recheck keeps the noncreature artifact legal and halts at the choice.
#[test]
fn harms_way_does_not_resolve_when_its_target_leaves_the_any_target_domain() {
    let (mut runner, harms_way, golem) = golem_fixture("Harm's Way", HARMS_WAY);
    let mut commit = runner.cast(harms_way).target_objects(&[golem]).commit();
    strip_creature(commit.state_mut(), golem);
    let golem_obj = &commit.state().objects[&golem];
    assert_eq!(
        golem_obj.zone,
        Zone::Battlefield,
        "positive guard: still on the battlefield"
    );
    assert!(
        !golem_obj
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "positive guard: no longer a creature"
    );
    let cast = commit.resolve();
    assert!(
        matches!(cast.final_waiting_for(), WaitingFor::Priority { .. }),
        "an illegal only target means no CR 609.7a choice: {:?}",
        cast.final_waiting_for()
    );
    assert!(cast.state().stack.is_empty());
    assert_eq!(cast.zone_of(harms_way), Zone::Graveyard);
    assert!(
        cast.state().pending_damage_replacements.is_empty(),
        "no Harm's Way shield is installed"
    );

    let (mut runner, harms_way, golem) = golem_fixture("Harm's Way", HARMS_WAY);
    let cast = runner.cast(harms_way).target_objects(&[golem]).resolve();
    assert!(
        matches!(
            cast.final_waiting_for(),
            WaitingFor::DamageSourceChoice { .. }
        ),
        "paired positive: a legal artifact-creature target resolves to the source choice, got {:?}",
        cast.final_waiting_for()
    );
}

/// T1e — CR 608.2b + CR 115.4 for the whole `DealDamage { target: Any }` class:
/// Lightning Strike's only target stops being a creature while it is on the
/// stack, so the spell doesn't resolve and deals no damage. The paired positive
/// deals 3 to the unmutated Golem. Reverting the resolution domain recheck lets
/// the Strike resolve and emit `DamageDealt` to the noncreature artifact.
#[test]
fn lightning_strike_does_not_resolve_when_its_target_leaves_the_any_target_domain() {
    let (mut runner, strike, golem) = golem_fixture("Lightning Strike", LIGHTNING_STRIKE);
    let mut commit = runner.cast(strike).target_objects(&[golem]).commit();
    strip_creature(commit.state_mut(), golem);
    let golem_obj = &commit.state().objects[&golem];
    assert_eq!(
        golem_obj.zone,
        Zone::Battlefield,
        "positive guard: still on the battlefield"
    );
    assert!(
        !golem_obj
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "positive guard: no longer a creature"
    );
    let cast = commit.resolve();
    assert_eq!(cast.zone_of(strike), Zone::Graveyard);
    assert!(
        !cast.events().iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt { target: TargetRef::Object(id), .. } if *id == golem
        )),
        "an illegal only target is dealt no damage: {:?}",
        cast.events()
    );

    let (mut runner, strike, golem) = golem_fixture("Lightning Strike", LIGHTNING_STRIKE);
    let cast = runner.cast(strike).target_objects(&[golem]).resolve();
    assert_eq!(cast.zone_of(strike), Zone::Graveyard);
    assert_eq!(
        cast.zone_of(golem),
        Zone::Graveyard,
        "paired positive: lethal damage moves the legal target to its graveyard"
    );
    assert!(cast.events().iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt {
            source_id,
            target: TargetRef::Object(id),
            amount: 3,
            is_combat: false,
            ..
        } if *source_id == strike && *id == golem
    )));
}

/// T2 — CR 609.7a: a spell on the stack is a source of your choice. P1 casts
/// Lightning Strike at P0; P0 responds with Harm's Way at P1's Wall and chooses
/// the Strike. The Wall takes 2, P0 takes 1. Reverting the production leaves P0
/// at −3 and the Wall undamaged.
#[test]
fn harms_way_redirects_a_lightning_strike_on_the_stack_to_a_chosen_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    scenario.with_library_top(P0, &["P0 draw"]);
    scenario.with_library_top(P1, &["P1 draw"]);
    let strike = scenario
        .add_spell_to_hand_from_oracle(P1, "Lightning Strike", true, LIGHTNING_STRIKE)
        .id();
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P0, "Harm's Way", true, HARMS_WAY)
        .id();
    let wall = scenario.add_creature(P1, "Wall", 0, 5).id();
    let mut runner = scenario.build();

    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);

    let mut strike_commit = runner.cast(strike).target_player(P0).commit();
    strike_commit
        .act(GameAction::PassPriority)
        .expect("P1 passes priority to P0");
    let response = strike_commit
        .cast(harms_way)
        .target_objects(&[wall])
        .resolve();
    let WaitingFor::DamageSourceChoice { options, .. } = response.final_waiting_for() else {
        panic!(
            "Harm's Way must stop at its source choice, got {:?}",
            response.final_waiting_for()
        );
    };
    assert!(
        options.contains(&strike),
        "CR 609.7a: the spell on the stack is offered as a source: {options:?}"
    );
    strike_commit
        .act(GameAction::ChooseDamageSource { source: strike })
        .expect("P0 chooses Lightning Strike as the source");

    let outcome = strike_commit.resolve();
    assert_eq!(
        outcome.life_delta(P0),
        -1,
        "1 of the Strike's 3 stays on P0"
    );
    assert_eq!(
        outcome.state().objects[&wall].damage_marked(Reader::Outside),
        2,
        "2 of the Strike's 3 is dealt to the chosen creature"
    );
    assert_eq!(
        outcome.life_delta(P1),
        0,
        "the Strike's controller takes nothing"
    );
}

/// Cast Harm's Way at `target` in P0's main phase and choose `source`.
fn install_harms_way(
    runner: &mut GameRunner,
    harms_way: ObjectId,
    target: TargetRef,
    source: ObjectId,
) {
    let cast = match target {
        TargetRef::Player(player) => runner.cast(harms_way).target_player(player).resolve(),
        TargetRef::Object(id) => runner.cast(harms_way).target_objects(&[id]).resolve(),
    };
    let wait = cast.final_waiting_for().clone();
    choose_source(runner, &wait, source);
}

fn partial_redirect_fixture() -> (GameScenario, ObjectId, ObjectId, [ObjectId; 2]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    scenario.with_library_top(P0, &["P0 draw"]);
    scenario.with_library_top(P1, &["P1 draw"]);
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P0, "Harm's Way", true, HARMS_WAY)
        .id();
    let wall = scenario.add_creature(P1, "Wall", 0, 5).id();
    let passages = std::array::from_fn(|_| {
        scenario
            .add_spell_to_hand_from_oracle(P1, "Shielded Passage", true, SHIELDED_PASSAGE)
            .id()
    });
    (scenario, harms_way, wall, passages)
}

fn shield_redirect_recipient(runner: &mut GameRunner, wall: ObjectId, passages: [ObjectId; 2]) {
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    for passage in passages {
        let outcome = runner.cast(passage).target_objects(&[wall]).resolve();
        assert_eq!(outcome.zone_of(passage), Zone::Graveyard);
    }
}

/// CR 614.9 + CR 702.26b: if the chosen recipient phases out while the damage
/// spell is on the stack, the original recipient takes the whole hit.
#[test]
fn harms_way_leaves_all_damage_on_original_recipient_after_target_phases_out() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::End);
    scenario.with_library_top(P0, &["P0 draw"]);
    scenario.with_library_top(P1, &["P1 draw"]);
    let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P0, "Harm's Way", true, HARMS_WAY)
        .id();
    let strike = scenario
        .add_spell_to_hand_from_oracle(P1, "Lightning Strike", true, LIGHTNING_STRIKE)
        .id();
    let slip = scenario
        .add_spell_to_hand_from_oracle(
            P1,
            "Slip Out the Back",
            true,
            "Put a +1/+1 counter on target creature. It phases out. (Treat it and anything attached to it as though they don't exist until its controller's next turn.)",
        )
        .id();
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P1);
    let life_before = runner.life(P0);

    let mut cast = runner.cast(strike).target_player(P0).commit();
    cast.act(GameAction::PassPriority).unwrap();
    let response = cast.cast(harms_way).target_object(bears).resolve();
    assert!(matches!(
        response.final_waiting_for(),
        WaitingFor::DamageSourceChoice { player, options, .. }
            if *player == P0 && options.contains(&strike)
    ));
    cast.act(GameAction::ChooseDamageSource { source: strike })
        .unwrap();

    let mut slip_cast = cast.cast(slip).target_object(bears).commit();
    slip_cast.act(GameAction::PassPriority).unwrap();
    slip_cast.act(GameAction::PassPriority).unwrap();
    assert_eq!(cast.state().objects[&slip].zone, Zone::Graveyard);
    assert_eq!(cast.state().objects[&bears].zone, Zone::Battlefield);
    assert!(!cast.state().objects[&bears].is_phased_in());
    assert_eq!(cast.state().objects[&strike].zone, Zone::Stack);
    cast.resolve();

    assert_eq!(runner.state().objects[&strike].zone, Zone::Graveyard);
    assert_eq!(damage_marked(&runner, bears), 0);
    assert_eq!(runner.life(P0), life_before - 3);
    let hits: Vec<_> = runner
        .state()
        .damage_dealt_this_turn
        .iter()
        .filter(|record| record.source_id == strike)
        .map(|record| (record.target.clone(), record.amount))
        .collect();
    assert_eq!(hits, [(TargetRef::Player(P0), 3)]);
}

fn answer_partial_redirect(
    runner: &mut GameRunner,
    source: ObjectId,
    wall: ObjectId,
    life_before: i32,
    kind: DamageKindFilter,
) {
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the redirected damage must ask P1 to order the two shields, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(candidates.len(), 2);
    // Shielded Passage is hosted on its protected creature.
    let prevention_host = candidates[1].source_id;
    assert_eq!(prevention_host, wall);
    assert_eq!(
        runner.life(P0),
        life_before,
        "the remainder is still pending"
    );
    assert_eq!(damage_marked(runner, wall), 0);

    let result = runner
        .act(GameAction::ChooseReplacement { index: 1 })
        .expect("P1 chooses the second Shielded Passage");
    assert_eq!(runner.life(P0), life_before - 1);
    assert_eq!(damage_marked(runner, wall), 0);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());
    let is_combat = kind == DamageKindFilter::CombatOnly;
    let prevention_source = if is_combat { prevention_host } else { source };
    assert!(result.events.iter().any(|event| matches!(
        event,
        GameEvent::DamagePrevented {
            damage_batch_id: _,
            source_id,
            target: TargetRef::Object(id),
            amount: 2,
            hits,
            is_combat: combat,
        } if *source_id == prevention_source && *id == wall
            // The dealer is named even where `source_id` is the shield's host.
            && hits.get().iter().map(|hit| (hit.source_id, hit.amount)).eq([(source, 2)])
            && *combat.get() == Some(is_combat)
    )));
    assert!(result.events.iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt {
            source_id,
            target: TargetRef::Player(P0),
            amount: 1,
            is_combat: combat,
            ..
        } if *source_id == source && *combat == is_combat
    )));
}

/// CR 614.9 + CR 616.1f: the redirected part has a new affected player,
/// who chooses a shield before either portion is dealt (#10426).
#[test]
fn partial_redirect_preserves_the_spell_recipients_replacement_choice() {
    let (mut scenario, harms_way, wall, passages) = partial_redirect_fixture();
    let strike = scenario
        .add_spell_to_hand_from_oracle(P1, "Lightning Strike", true, LIGHTNING_STRIKE)
        .id();
    let mut runner = scenario.build();
    shield_redirect_recipient(&mut runner, wall, passages);
    let life_before = runner.life(P0);

    let mut strike_commit = runner.cast(strike).target_player(P0).commit();
    strike_commit.act(GameAction::PassPriority).unwrap();
    let response = strike_commit
        .cast(harms_way)
        .target_objects(&[wall])
        .resolve();
    let WaitingFor::DamageSourceChoice {
        player, options, ..
    } = response.final_waiting_for()
    else {
        panic!("Harm's Way must offer the stacked Lightning Strike");
    };
    assert_eq!(*player, P0);
    assert!(options.contains(&strike));
    strike_commit
        .act(GameAction::ChooseDamageSource { source: strike })
        .unwrap();
    strike_commit.resolve();

    answer_partial_redirect(
        &mut runner,
        strike,
        wall,
        life_before,
        DamageKindFilter::NoncombatOnly,
    );
    assert_eq!(runner.state().objects[&strike].zone, Zone::Graveyard);
}

/// CR 510.2 + CR 616.1f: the combat split and P1's ordering choice survive
/// save and load during the combat damage step (#10426).
#[test]
fn partial_redirect_preserves_the_combat_recipients_replacement_choice_after_load() {
    let (mut scenario, harms_way, wall, passages) = partial_redirect_fixture();
    let attacker = scenario.add_creature(P1, "Attacker", 3, 3).id();
    let mut runner = scenario.build();
    shield_redirect_recipient(&mut runner, wall, passages);
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P0))])
        .unwrap();
    if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        runner.pass_both_players();
    }
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner.declare_blockers(&[]).unwrap();
    }
    runner.act(GameAction::PassPriority).unwrap();
    install_harms_way(&mut runner, harms_way, TargetRef::Object(wall), attacker);
    let life_before = runner.life(P0);
    runner.combat_damage();

    let saved =
        serde_json::to_string(&PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored: PersistedGameState = serde_json::from_str(&saved).unwrap();
    let mut runner = GameRunner::from_state(restored.into_game_state().unwrap());
    answer_partial_redirect(
        &mut runner,
        attacker,
        wall,
        life_before,
        DamageKindFilter::CombatOnly,
    );
}

const PREY_UPON: &str = "Target creature you control fights target creature you don't control. (Each deals damage equal to its power to the other.)";

/// CR 101.4 + CR 616.1: both combat damage results can ask for a replacement
/// order. The redirected hit goes to the active player's creature.
#[test]
fn partial_redirect_orders_combat_counter_choices_by_recipient_after_reload() {
    use engine::types::counter::CounterType;
    use engine::types::mana::ManaColor;
    use engine::types::proposed_event::{CounterPlacement, ProposedEvent};

    const VORINCLEX: &str = "Trample, haste\nIf you would put one or more counters on a permanent or player, put twice that many of each of those kinds of counters on that permanent or player instead.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elf = scenario
        .add_creature(P0, "Glistener Elf", 1, 1)
        .from_oracle_text_with_keywords(&["Infect"], "Infect (This creature deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)")
        .id();
    let crusader = scenario
        .add_creature(P1, "Zhalfirin Crusader", 2, 2)
        .from_oracle_text_with_keywords(&["Flanking"], ZHALFIRIN_CRUSADER)
        .id();
    let [attacking_vorinclex, defending_vorinclex] = [P0, P1].map(|player| {
        scenario
            .add_creature_from_oracle(player, "Vorinclex, Monstrous Raider", 6, 6, VORINCLEX)
            .id()
    });
    let growth = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Giant Growth",
            true,
            "Target creature gets +3/+3 until end of turn.",
        )
        .id();
    let forest = scenario.add_basic_land(P0, ManaColor::Green);
    let plains = [0, 1].map(|_| scenario.add_basic_land(P1, ManaColor::White));
    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(elf, AttackTarget::Player(P1))])
        .unwrap();
    for _ in 0..2 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    runner.declare_blockers(&[(crusader, elf)]).unwrap();

    pass_to_redirect_seat(&mut runner, P0);
    runner.activate(forest, 0).resolve();
    let growth_outcome = runner.cast(growth).target_object(elf).resolve();
    assert_eq!(growth_outcome.zone_of(growth), Zone::Graveyard);
    assert_eq!(runner.state().objects[&elf].power(Reader::Outside), Some(4));
    pass_to_redirect_seat(&mut runner, P1);
    for land in plains {
        runner.activate(land, 0).resolve();
    }
    runner
        .activate(crusader, 0)
        .target_object(attacking_vorinclex)
        .resolve();
    assert!(runner.state().stack.is_empty());
    runner.combat_damage();

    let counter_order = |runner: &GameRunner, expected_player, target, amount, first| {
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected a combat counter choice, got {:?}",
                runner.state().waiting_for
            );
        };
        let pending = &runner
            .state()
            .pending_replacement
            .as_ref()
            .unwrap()
            .proposed;
        assert_eq!(
            *player, expected_player,
            "combat counter choice for {pending:?}"
        );
        assert!(
            matches!(pending, ProposedEvent::AddCounter {
            placement: CounterPlacement::Object { object_id, counter_type: CounterType::Minus1Minus1, .. }, count, ..
        } if *object_id == target && *count == amount),
            "wrong counter event: {pending:?}"
        );
        assert_eq!(candidates.len(), 2);
        candidates
            .iter()
            .position(|candidate| candidate.source_id == first)
            .unwrap()
    };
    let first = counter_order(&runner, P0, attacking_vorinclex, 1, attacking_vorinclex);
    runner
        .act(GameAction::ChooseReplacement { index: first })
        .unwrap();
    let mut runner = reload_redirect(&runner);
    assert_eq!(
        runner.state().objects[&attacking_vorinclex]
            .counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1),
        Some(&1)
    );
    let second = counter_order(&runner, P1, crusader, 3, defending_vorinclex);
    let result = runner
        .act(GameAction::ChooseReplacement { index: second })
        .unwrap();
    assert!(result
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::CounterAdded {
        object_id, counter_type: CounterType::Minus1Minus1, count: 2, ..
    } if *object_id == crusader)));
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().pending_combat_lifelink.is_none());
    let hits: Vec<_> = runner
        .state()
        .damage_dealt_this_turn
        .iter()
        .filter(|record| record.source_id == elf)
        .map(|record| (record.target.clone(), record.amount))
        .collect();
    assert_eq!(
        hits,
        [
            (TargetRef::Object(attacking_vorinclex), 1),
            (TargetRef::Object(crusader), 3)
        ]
    );
}

const LEYLINE_OF_HOPE: &str = "If this card is in your opening hand, you may begin the game with it on the battlefield.\nIf you would gain life, you gain that much life plus 1 instead.\nAs long as you have at least 7 life more than your starting life total, creatures you control get +2/+2.";
const RHOX_FAITHMENDER: &str = "Lifelink (Damage dealt by this creature also causes you to gain that much life.)\nIf you would gain life, you gain twice that much life instead.";

fn choose_real_gain(runner: &mut GameRunner, player: PlayerId, first: ObjectId) -> Vec<GameEvent> {
    let WaitingFor::ReplacementChoice {
        player: chooser,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a lifelink result choice for {player:?}, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*chooser, player);
    assert_eq!(candidates.len(), 2);
    assert!(
        matches!(runner.state().pending_replacement.as_ref().map(|pending| &pending.proposed),
        Some(engine::types::proposed_event::ProposedEvent::LifeGain { player_id, .. }) if *player_id == player)
    );
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id == first)
        .expect("the requested printed gain replacement is offered");
    runner
        .act(GameAction::ChooseReplacement { index })
        .unwrap()
        .events
}

/// CR 101.4 + CR 616.1 + CR 702.15e: both fighters' gains consult in
/// player order, even though only the first fighter's hit was split.
#[test]
fn partial_redirect_fight_stages_all_lifelink_gains_in_player_order() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nighthawk = scenario
        .add_creature(P0, "Vampire Nighthawk", 2, 3)
        .from_oracle_text_with_keywords(
            &["Flying", "Deathtouch", "Lifelink"],
            "Flying\nDeathtouch\nLifelink",
        )
        .id();
    let chaplain = scenario
        .add_creature(P1, "Daybreak Chaplain", 1, 3)
        .from_oracle_text_with_keywords(&["Lifelink"], "Lifelink")
        .id();
    let wall = scenario.add_creature(P1, "Wall", 0, 7).id();
    let prey = scenario
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Giant Growth",
            true,
            "Target creature gets +3/+3 until end of turn.",
        )
        .id();
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P1, "Harm's Way", true, HARMS_WAY)
        .id();
    let doublers = [P0, P1].map(|player| {
        scenario.add_enchantment_from_oracle(player, "Leyline of Hope", LEYLINE_OF_HOPE);
        scenario
            .add_creature(player, "Rhox Faithmender", 1, 5)
            .from_oracle_text_with_keywords(&["Lifelink"], RHOX_FAITHMENDER)
            .id()
    });
    let mut runner = scenario.build();
    runner.cast(growth).target_object(nighthawk).resolve();
    let mut pending = runner
        .cast(prey)
        .target_objects(&[nighthawk, chaplain])
        .commit();
    pending.act(GameAction::PassPriority).unwrap();
    let answer = pending.cast(harms_way).target_object(wall).resolve();
    assert!(
        matches!(answer.final_waiting_for(), WaitingFor::DamageSourceChoice { player, options, .. }
        if *player == P1 && options.contains(&nighthawk))
    );
    pending
        .act(GameAction::ChooseDamageSource { source: nighthawk })
        .unwrap();
    pending.resolve();

    let mut events = choose_real_gain(&mut runner, P0, doublers[0]);
    assert_eq!((runner.life(P0), runner.life(P1)), (20, 20));
    let saved =
        serde_json::to_string(&PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored: PersistedGameState = serde_json::from_str(&saved).unwrap();
    let mut runner = GameRunner::from_state(restored.into_game_state().unwrap());
    events.extend(choose_real_gain(&mut runner, P1, doublers[1]));
    assert_eq!((runner.life(P0), runner.life(P1)), (31, 23));
    let gains: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id, amount, ..
            } if *amount > 0 => Some((*player_id, *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(gains, [(P0, 11), (P1, 3)]);
    // CR 120.3f + CR 702.15b: each gain, parked on a CR 616.1 choice inside the split batch
    // and settled after its answer, still names the fighter whose damage caused it.
    // `DamageResultSource` equality is transparent, so the sources are read by `.0`.
    let named: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id,
                amount,
                damage_source,
                ..
            } if *amount > 0 => Some((*player_id, damage_source.0)),
            _ => None,
        })
        .collect();
    assert_eq!(named, [(P0, Some(nighthawk)), (P1, Some(chaplain))]);
    assert_eq!(runner.state().objects[&prey].zone, Zone::Graveyard);
    let from_fighter: Vec<_> = runner
        .state()
        .damage_dealt_this_turn
        .iter()
        .filter(|record| record.source_id == nighthawk)
        .map(|record| record.amount)
        .collect();
    assert_eq!(from_fighter.iter().sum::<u32>(), 5);
    assert_eq!(from_fighter.len(), 2);
}

/// CR 614.9 + CR 702.15b: a saved child from before the schedule field still
/// belongs to the same damage and life-gain event as the primary hit.
#[test]
fn partial_redirect_legacy_queued_child_keeps_one_lifelink_gain() {
    fn use_legacy_queued_child(value: &mut serde_json::Value, child: &serde_json::Value) -> usize {
        match value {
            serde_json::Value::Object(fields) => {
                if fields
                    .get("effect")
                    .and_then(|effect| effect["type"].as_str())
                    == Some("ResumeDamageBatch")
                {
                    let replaced = fields.get_mut("effect").unwrap()["replaced"]
                        .as_array_mut()
                        .unwrap();
                    let index = replaced
                        .iter()
                        .position(|portion| portion["target"] == child["target"])
                        .expect("the batch has already consulted the redirected hit");
                    assert_eq!(replaced.remove(index)["amount"], 2);
                    let batch = fields.get_mut("context").unwrap()["parked_damage_batch"]
                        .as_object_mut()
                        .unwrap();
                    assert!(batch.remove("schedule").is_some());
                    assert!(batch
                        .insert("split".to_string(), serde_json::json!([child]))
                        .is_none());
                    batch.remove("awaited_context");
                    return 1;
                }
                fields
                    .values_mut()
                    .map(|value| use_legacy_queued_child(value, child))
                    .sum()
            }
            serde_json::Value::Array(items) => items
                .iter_mut()
                .map(|value| use_legacy_queued_child(value, child))
                .sum(),
            _ => 0,
        }
    }

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let fighter = scenario
        .add_creature(P0, "Vampire Nighthawk", 2, 3)
        .from_oracle_text_with_keywords(&["Flying", "Deathtouch", "Lifelink"], VAMPIRE_NIGHTHAWK)
        .id();
    scenario.with_counter(fighter, engine::types::counter::CounterType::Plus1Plus1, 2);
    let crusader = scenario
        .add_creature(P1, "Zhalfirin Crusader", 2, 2)
        .from_oracle_text_with_keywords(&["Flanking"], ZHALFIRIN_CRUSADER)
        .id();
    let wall = scenario.add_creature(P0, "Wall", 0, 7).id();
    scenario.add_enchantment_from_oracle(P0, "Leyline of Hope", LEYLINE_OF_HOPE);
    let furnace = scenario.add_enchantment_from_oracle(P0, "Furnace of Rath",
        "If a source would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.").id();
    let fight = scenario
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Giant Growth",
            true,
            "Target creature gets +3/+3 until end of turn.",
        )
        .id();
    let mending = scenario
        .add_spell_to_hand_from_oracle(P1, "Mending Hands", true, MENDING_HANDS)
        .id();
    let mut runner = scenario.build();
    runner.cast(growth).target_object(fighter).resolve();
    assert_eq!(
        runner.state().objects[&fighter].power(Reader::Outside),
        Some(7)
    );
    pass_to_redirect_seat(&mut runner, P1);
    runner.cast(mending).target_object(crusader).resolve();
    pass_to_redirect_seat(&mut runner, P1);
    for mana in [ManaType::Colorless, ManaType::White] {
        assert!(runner
            .state_mut()
            .add_mana_to_pool(P1, ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .is_some());
    }
    runner.activate(crusader, 0).target_object(wall).resolve();
    runner
        .cast(fight)
        .target_objects(&[fighter, crusader])
        .resolve();

    let WaitingFor::ReplacementChoice {
        player: P1,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("the initial damage choice must belong to the Crusader's controller");
    };
    assert_eq!(candidates.len(), 3);
    let redirect = candidates
        .iter()
        .position(|candidate| {
            candidate.source_id == crusader
                && candidate.description == "One-shot damage replacement"
        })
        .unwrap();
    runner
        .act(GameAction::ChooseReplacement { index: redirect })
        .unwrap();

    let mut saved =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    // Older batches could save the same child before re-proposing it. Restore
    // that wire shape with the cap already applied and the Furnace still due.
    let engine::types::proposed_event::ProposedEvent::Damage { applied, .. } = &runner
        .state()
        .pending_replacement
        .as_ref()
        .unwrap()
        .proposed
    else {
        panic!("the primary hit must still be awaiting replacement");
    };
    assert_eq!(applied.len(), 1);
    let queued_child = serde_json::json!({
        "source": fighter, "target": TargetRef::Object(wall), "amount": 1, "applied": applied,
    });
    assert_eq!(use_legacy_queued_child(&mut saved, &queued_child), 1);
    let restored: PersistedGameState = serde_json::from_value(saved).unwrap();
    let mut runner = GameRunner::from_state(restored.into_game_state().unwrap());
    let WaitingFor::ReplacementChoice {
        player: P1,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("the earlier save must recover the primary recipient's second choice");
    };
    assert_eq!(candidates.len(), 2);
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_id == furnace));
    let prevent = candidates
        .iter()
        .position(|candidate| candidate.source_id != furnace)
        .unwrap();
    let result = runner
        .act(GameAction::ChooseReplacement { index: prevent })
        .unwrap();

    assert_eq!(runner.state().objects[&fight].zone, Zone::Graveyard);
    assert!(result.events.iter().any(|event| matches!(event,
        GameEvent::DamageDealt { source_id, target: TargetRef::Object(object), amount: 4, .. }
        if *source_id == fighter && *object == crusader)));
    assert!(result.events.iter().any(|event| matches!(event,
        GameEvent::DamageDealt { source_id, target: TargetRef::Object(object), amount: 2, .. }
        if *source_id == fighter && *object == wall)));
    assert_eq!(runner.life(P0), 27);
}

const RAM_THROUGH: &str = "Target creature you control deals damage equal to its power to target creature you don't control. If the creature you control has trample, excess damage is dealt to that creature's controller instead.";
const WARHAMMER: &str = "Equipped creature gets +3/+0 and has trample and lifelink.\nEquip {3}";
const PARIAH: &str = "Enchant creature\nAll damage that would be dealt to you is dealt to enchanted creature instead.";
const PHIAL: &str = "If you would draw a card while you have no cards in hand, draw two cards instead.\nIf you would gain life while you have 5 or less life, you gain twice that much life instead.\n{T}: Add one mana of any color.";
const CONSTRICTOR: &str = "If one or more counters would be put on an artifact or creature you control, that many plus one of each of those kinds of counters are put on that permanent instead.\nIf you would get one or more counters, you get that many plus one of each of those kinds of counters instead.";
const DOUBLING_SEASON: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.\nIf an effect would put one or more counters on a permanent you control, it puts twice that many of those counters on that permanent instead.";

const VAMPIRE_NIGHTHAWK: &str = "Flying\nDeathtouch (Any amount of damage this deals to a creature is enough to destroy it.)\nLifelink (Damage dealt by this creature also causes you to gain that much life.)";
const DAYBREAK_CHAPLAIN: &str =
    "Lifelink (Damage dealt by this creature also causes you to gain that much life.)";
const PIT_FIGHT: &str = "Target creature you control fights another target creature. (Each deals damage equal to its power to the other.)";

fn pass_to_redirect_seat(runner: &mut GameRunner, seat: PlayerId) {
    for _ in 0..3 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player } if player == seat => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            ref other => panic!("unexpected prompt before {seat:?} received priority: {other:?}"),
        }
    }
    panic!("{seat:?} never received priority");
}

fn gain_at_order_prompt(runner: &GameRunner, player: PlayerId) -> u32 {
    use engine::types::proposed_event::ProposedEvent;

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::ReplacementChoice { player: chooser, .. } if chooser == player),
        "expected the gain-order choice for {player:?}, got {:?}",
        runner.state().waiting_for
    );
    let pending = runner.state().pending_replacement.as_ref().unwrap();
    let ProposedEvent::LifeGain {
        player_id, amount, ..
    } = pending.proposed
    else {
        panic!("the order choice must be for a life gain");
    };
    assert_eq!(player_id, player);
    amount
}

/// CR 104.3a + CR 120.4b + CR 120.4c + CR 120.10 + CR 702.15b: the gain choice
/// follows committed damage. A departing recipient keeps its damage history
/// and excess allocation. It cannot lose life after leaving.
#[test]
fn partial_redirect_keeps_the_committed_hit_after_its_recipient_concedes() {
    const P2: PlayerId = PlayerId(2);
    for (chaplain_controller, departing_player) in [(P1, Some(P2)), (P2, Some(P2)), (P2, None)] {
        let mut scenario = GameScenario::new_n_player(3, 0);
        scenario.at_phase(Phase::PreCombatMain).with_life(P0, 5);
        let nighthawk = scenario
            .add_creature(P0, "Vampire Nighthawk", 2, 3)
            .from_oracle_text_with_keywords(
                &["Flying", "Deathtouch", "Lifelink"],
                VAMPIRE_NIGHTHAWK,
            )
            .id();
        let chaplain = scenario
            .add_creature(chaplain_controller, "Daybreak Chaplain", 1, 3)
            .from_oracle_text_with_keywords(&["Lifelink"], DAYBREAK_CHAPLAIN)
            .id();
        let growth = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Giant Growth",
                true,
                "Target creature gets +3/+3 until end of turn.",
            )
            .id();
        let prey = scenario
            .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
            .id();
        let harms_way = scenario
            .add_spell_to_hand_from_oracle(chaplain_controller, "Harm's Way", true, HARMS_WAY)
            .id();
        let phial = scenario
            .add_artifact_from_oracle(P0, "Phial of Galadriel", PHIAL)
            .id();
        scenario.add_enchantment_from_oracle(P0, "Leyline of Hope", LEYLINE_OF_HOPE);
        let mut runner = scenario.build();

        runner.cast(growth).target_object(nighthawk).resolve();
        pass_to_redirect_seat(&mut runner, chaplain_controller);
        let redirected = if chaplain_controller == P2 {
            TargetRef::Object(chaplain)
        } else {
            TargetRef::Player(P2)
        };
        let cast = runner.cast(harms_way);
        let shield = match &redirected {
            TargetRef::Object(object) => cast.target_object(*object),
            TargetRef::Player(player) => cast.target_player(*player),
        }
        .resolve();
        assert!(
            matches!(shield.final_waiting_for(), WaitingFor::DamageSourceChoice { player, options, .. }
        if *player == chaplain_controller && options.contains(&nighthawk))
        );
        runner
            .act(GameAction::ChooseDamageSource { source: nighthawk })
            .unwrap();
        pass_to_redirect_seat(&mut runner, P0);
        let fight = runner
            .cast(prey)
            .target_objects(&[nighthawk, chaplain])
            .resolve();
        let mut events = fight.events().to_vec();
        let chaplain_incarnation = runner.state().objects[&chaplain].incarnation;
        assert_eq!(gain_at_order_prompt(&runner, P0), 5);

        let mut runner = reload_redirect(&runner);
        if let Some(player_id) = departing_player {
            events.extend(
                runner
                    .act(GameAction::Concede { player_id })
                    .unwrap()
                    .events,
            );
            assert!(!engine::game::players::is_alive(runner.state(), player_id));
        }
        assert_eq!(gain_at_order_prompt(&runner, P0), 5);
        events.extend(choose_real_gain(&mut runner, P0, phial));
        assert_eq!(runner.life(P0), 16);
        let hits: Vec<_> = runner
            .state()
            .damage_dealt_this_turn
            .iter()
            .filter(|record| record.source_id == nighthawk)
            .collect();
        let reported: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::DamageDealt {
                    source_id,
                    target,
                    amount,
                    excess,
                    target_incarnation,
                    ..
                } if *source_id == nighthawk => {
                    Some((target.clone(), *amount, *excess, *target_incarnation))
                }
                _ => None,
            })
            .collect();
        let recorded: Vec<_> = hits
            .iter()
            .map(|hit| {
                (
                    hit.target.clone(),
                    hit.amount,
                    hit.excess,
                    hit.target_incarnation,
                )
            })
            .collect();
        assert_eq!(reported, recorded);
        if redirected == TargetRef::Object(chaplain) {
            // CR 120.10: five damage from Nighthawk shares one lethal point.
            assert_eq!(recorded, [(redirected, 5, 4, Some(chaplain_incarnation))]);
        } else {
            assert_eq!(recorded.len(), 2);
            assert!(recorded.contains(&(redirected, 2, 0, None)));
            assert!(recorded.contains(&(
                TargetRef::Object(chaplain),
                3,
                2,
                Some(chaplain_incarnation)
            )));
        }
        assert!(!events.iter().any(|event| matches!(event,
            GameEvent::LifeChanged { player_id: P2, amount, .. } if *amount < 0
        )));
        assert_eq!(runner.state().objects[&prey].zone, Zone::Graveyard);
    }
}

/// CR 104.3a + CR 101.4 + CR 702.15e: a staged gain does not outlive its
/// recipient while the surviving player's later gain choice is pending.
#[test]
fn partial_redirect_discards_a_staged_gain_for_a_departed_player() {
    const P2: PlayerId = PlayerId(2);
    let mut scenario = GameScenario::new_n_player(3, 0);
    scenario.at_phase(Phase::PreCombatMain);
    let nighthawk = scenario
        .add_creature(P0, "Vampire Nighthawk", 2, 3)
        .from_oracle_text_with_keywords(&["Flying", "Deathtouch", "Lifelink"], VAMPIRE_NIGHTHAWK)
        .id();
    let chaplain = scenario
        .add_creature(P2, "Daybreak Chaplain", 1, 3)
        .from_oracle_text_with_keywords(&["Lifelink"], DAYBREAK_CHAPLAIN)
        .id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Giant Growth",
            true,
            "Target creature gets +3/+3 until end of turn.",
        )
        .id();
    let fight = scenario
        .add_spell_to_hand_from_oracle(P2, "Pit Fight", true, PIT_FIGHT)
        .id();
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P2, "Harm's Way", true, HARMS_WAY)
        .id();
    let doublers = [P0, P2].map(|player| {
        scenario.add_enchantment_from_oracle(player, "Leyline of Hope", LEYLINE_OF_HOPE);
        scenario
            .add_creature(player, "Rhox Faithmender", 1, 5)
            .from_oracle_text_with_keywords(&["Lifelink"], RHOX_FAITHMENDER)
            .id()
    });
    let mut runner = scenario.build();

    runner.cast(growth).target_object(nighthawk).resolve();
    pass_to_redirect_seat(&mut runner, P2);
    let shield = runner.cast(harms_way).target_player(P1).resolve();
    assert!(
        matches!(shield.final_waiting_for(), WaitingFor::DamageSourceChoice { player, options, .. }
        if *player == P2 && options.contains(&nighthawk))
    );
    runner
        .act(GameAction::ChooseDamageSource { source: nighthawk })
        .unwrap();
    pass_to_redirect_seat(&mut runner, P2);
    runner
        .cast(fight)
        .target_objects(&[chaplain, nighthawk])
        .resolve();
    assert_eq!(gain_at_order_prompt(&runner, P0), 5);
    let mut events = choose_real_gain(&mut runner, P0, doublers[0]);
    assert_eq!(runner.life(P0), 20);
    assert_eq!(gain_at_order_prompt(&runner, P2), 1);

    let mut runner = reload_redirect(&runner);
    events.extend(
        runner
            .act(GameAction::Concede { player_id: P0 })
            .unwrap()
            .events,
    );
    assert!(!engine::game::players::is_alive(runner.state(), P0));
    assert_eq!(gain_at_order_prompt(&runner, P2), 1);
    events.extend(choose_real_gain(&mut runner, P2, doublers[1]));
    let gains: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::LifeChanged {
                player_id, amount, ..
            } if *amount > 0 => Some((*player_id, *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(gains, [(P2, 3)]);
    assert_eq!(runner.life(P1), 18);
    assert_eq!(runner.life(P2), 23);
    assert_eq!(runner.state().objects[&fight].zone, Zone::Graveyard);
}

fn reload_redirect(runner: &GameRunner) -> GameRunner {
    let encoded =
        serde_json::to_string(&PersistedGameState::capture(runner.state().clone())).unwrap();
    let decoded: PersistedGameState = serde_json::from_str(&encoded).unwrap();
    GameRunner::from_state(decoded.into_game_state().unwrap())
}

/// CR 120.4b–d + CR 616.1: replacement of the excess finishes before any
/// results are consulted. One life gain reads the amount surviving both splits.
#[test]
fn partial_redirect_excess_settles_before_gain_and_counter_choices() {
    use engine::game::effects::attach::attach_to;
    use engine::types::proposed_event::{CounterPlacement, ProposedEvent};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain).with_life(P0, 5);
    let elf = scenario.add_creature(P0, "Glistener Elf", 1, 1)
        .from_oracle_text_with_keywords(&["Infect"], "Infect (This creature deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)").id();
    let hammer = scenario
        .add_artifact_from_oracle(P0, "Loxodon Warhammer", WARHAMMER)
        .with_subtypes(vec!["Equipment"])
        .id();
    let phial = scenario
        .add_artifact_from_oracle(P0, "Phial of Galadriel", PHIAL)
        .id();
    scenario.add_enchantment_from_oracle(P0, "Leyline of Hope", LEYLINE_OF_HOPE);
    let sturdy = scenario.add_creature(P0, "Sturdy", 0, 8).id();
    let primary = scenario
        .add_creature(P1, "Zhalfirin Crusader", 2, 2)
        .from_oracle_text_with_keywords(&["Flanking"], ZHALFIRIN_CRUSADER)
        .id();
    let nomads = scenario
        .add_creature(P1, "Nomads en-Kor", 1, 1)
        .from_oracle_text(NOMADS_EN_KOR)
        .id();
    let wall = scenario.add_creature(P1, "Wall", 0, 7).id();
    let pariah = scenario
        .add_enchantment_from_oracle(P1, "Pariah", PARIAH)
        .with_subtypes(vec!["Aura"])
        .id();
    let doubler = scenario
        .add_enchantment_from_oracle(P1, "Doubling Season", DOUBLING_SEASON)
        .id();
    scenario
        .add_creature(P1, "Winding Constrictor", 2, 3)
        .from_oracle_text(CONSTRICTOR);
    let jade = scenario
        .add_artifact_from_oracle(P0, "Jade Monolith", JADE_MONOLITH)
        .id();
    let pass = scenario
        .add_spell_to_hand_from_oracle(P1, "Shielded Passage", true, SHIELDED_PASSAGE)
        .id();
    let ram = scenario
        .add_spell_to_hand_from_oracle(P0, "Ram Through", true, RAM_THROUGH)
        .id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Giant Growth",
            true,
            "Target creature gets +3/+3 until end of turn.",
        )
        .id();
    scenario.with_mana_pool(
        P1,
        [ManaType::Colorless, ManaType::White]
            .into_iter()
            .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), hammer, elf);
    attach_to(runner.state_mut(), pariah, nomads);
    assert!(runner.state().objects[&elf].attachments.contains(&hammer));
    assert!(runner.state().objects[&nomads]
        .attachments
        .contains(&pariah));
    runner.cast(growth).target_object(elf).resolve();
    assert_eq!(runner.state().objects[&elf].power(Reader::Outside), Some(7));
    assert!(runner
        .state_mut()
        .add_mana_to_pool(
            P0,
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![])
        )
        .is_some());
    let jade_cast = runner.activate(jade, 0).target_object(wall).resolve();
    choose_source(&mut runner, jade_cast.final_waiting_for(), elf);

    let give_defender_priority = |runner: &mut GameRunner| {
        assert!(runner.state().stack.is_empty());
        runner.state_mut().priority_player = P1;
        runner.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
    };
    give_defender_priority(&mut runner);
    runner.cast(pass).target_object(wall).resolve();
    give_defender_priority(&mut runner);
    runner.activate(nomads, 0).target_object(wall).resolve();
    give_defender_priority(&mut runner);
    let response = runner.activate(primary, 0).target_object(sturdy).resolve();
    assert!(matches!(
        response.final_waiting_for(),
        WaitingFor::Priority { player } if *player == P0
    ));
    runner.cast(ram).target_objects(&[elf, primary]).resolve();
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected a choice at the redirected excess, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(candidates.len(), 2);
    assert!(
        matches!(runner.state().pending_replacement.as_ref().map(|pending| &pending.proposed),
        Some(ProposedEvent::Damage { source_id, target: TargetRef::Object(object), amount: 1, .. })
            if *source_id == elf && *object == wall)
    );
    assert_eq!(runner.life(P0), 5);
    assert!(runner
        .state()
        .damage_dealt_this_turn
        .iter()
        .all(|record| record.source_id != elf));
    let jade_index = candidates
        .iter()
        .position(|candidate| candidate.description == "One-shot damage replacement")
        .unwrap();
    let passage_index = 1 - jade_index;
    let incarnation = runner.state().objects[&elf].incarnation;
    for (index, extra, gain) in [(jade_index, true, 15), (passage_index, false, 13)] {
        let mut branch = reload_redirect(&runner);
        branch.act(GameAction::ChooseReplacement { index }).unwrap();
        assert_eq!(branch.life(P0), 5);
        assert_eq!(gain_at_order_prompt(&branch, P0), if extra { 7 } else { 6 });
        assert!(branch
            .state()
            .damage_dealt_this_turn
            .iter()
            .all(|record| record.source_id != elf || record.target == TargetRef::Object(sturdy)));
        let mut branch = reload_redirect(&branch);
        let mut events = choose_real_gain(&mut branch, P0, phial);
        let mut counters = Vec::new();
        for _ in 0..2 {
            let WaitingFor::ReplacementChoice {
                player, candidates, ..
            } = &branch.state().waiting_for
            else {
                panic!(
                    "expected a P1 damage-result choice, got {:?}",
                    branch.state().waiting_for
                );
            };
            assert_eq!(*player, P1);
            let pending = branch.state().pending_replacement.as_ref().unwrap();
            let ProposedEvent::AddCounter {
                placement: CounterPlacement::Object { object_id, .. },
                ..
            } = &pending.proposed
            else {
                panic!(
                    "expected a creature damage result, got {:?}",
                    pending.proposed
                );
            };
            counters.push(*object_id);
            let index = candidates
                .iter()
                .position(|candidate| candidate.source_id == doubler)
                .unwrap();
            events.extend(
                branch
                    .act(GameAction::ChooseReplacement { index })
                    .unwrap()
                    .events,
            );
        }
        assert_eq!(counters, [primary, nomads]);
        assert_eq!(branch.life(P0), 5 + gain);
        let gains: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::LifeChanged {
                    player_id, amount, ..
                } if *player_id == P0 && *amount > 0 => Some(*amount),
                _ => None,
            })
            .collect();
        assert_eq!(gains, [gain]);
        let prevented_damage: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::DamagePrevented {
                    source_id,
                    target: TargetRef::Object(object),
                    amount,
                    ..
                } if *object == wall => Some((*source_id, *amount)),
                _ => None,
            })
            .collect();
        if extra {
            assert!(prevented_damage.is_empty());
        } else {
            assert_eq!(prevented_damage, [(elf, 1)]);
        }
        assert_eq!(branch.state().objects[&ram].zone, Zone::Graveyard);
        assert!(matches!(
            branch.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        let mut records: Vec<_> = branch
            .state()
            .damage_dealt_this_turn
            .iter()
            .filter(|record| record.source_id == elf)
            .collect();
        assert!(records
            .iter()
            .all(|record| record.source_incarnation == Some(incarnation)));
        let expected = [
            (TargetRef::Object(sturdy), 1),
            (TargetRef::Object(primary), 1),
            (TargetRef::Object(nomads), 4),
        ];
        for (target, amount) in expected {
            let index = records
                .iter()
                .position(|record| record.target == target && record.amount == amount)
                .unwrap();
            if target == TargetRef::Object(primary) {
                assert_eq!(records[index].excess, 0);
            }
            records.remove(index);
        }
        if extra {
            assert_eq!(records.len(), 1);
            assert_eq!(
                (records[0].target.clone(), records[0].amount),
                (TargetRef::Player(P0), 1)
            );
        } else {
            assert!(records.is_empty());
        }
    }
}

/// CR 120.4a–b + CR 614.9: a cap assigned to the primary recipient
/// changes its two-point leg without touching Ram Through's five-point excess.
#[test]
fn partial_redirect_partitions_intrinsic_excess_before_a_creature_redirect() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let trampler = scenario
        .add_creature(P0, "Duskdale Wurm", 7, 7)
        .from_oracle_text_with_keywords(
            &["Trample"],
            "Trample (This creature can deal excess combat damage to the player or planeswalker it's attacking.)",
        )
        .id();
    let crusader = scenario
        .add_creature(P1, "Zhalfirin Crusader", 2, 2)
        .from_oracle_text_with_keywords(&["Flanking"], ZHALFIRIN_CRUSADER)
        .id();
    let wall = scenario.add_creature(P0, "Wall", 0, 5).id();
    let ram = scenario
        .add_spell_to_hand_from_oracle(P0, "Ram Through", true, RAM_THROUGH)
        .id();
    let mut runner = scenario.build();
    for mana in [ManaType::Colorless, ManaType::White] {
        assert!(runner
            .state_mut()
            .add_mana_to_pool(P1, ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .is_some());
    }
    runner.act(GameAction::PassPriority).unwrap();
    let activation = runner.activate(crusader, 0).target_object(wall).resolve();
    assert!(matches!(
        activation.final_waiting_for(),
        WaitingFor::Priority { player } if *player == P0
    ));
    let outcome = runner
        .cast(ram)
        .target_objects(&[trampler, crusader])
        .resolve();

    assert_eq!(outcome.zone_of(ram), Zone::Graveyard);
    assert_eq!(
        outcome.state().objects[&wall].damage_marked(Reader::Outside),
        1
    );
    assert_eq!(outcome.life_delta(P1), -5);
    assert_eq!(
        outcome.state().objects[&crusader].damage_marked(Reader::Outside),
        1
    );
    assert_eq!(outcome.zone_of(crusader), Zone::Battlefield);
}

/// CR 120.4a + CR 120.10 + CR 614.9: returning the overflow does not
/// change the original allocation. The returned damage can be dealt in excess.
#[test]
fn partial_redirect_reports_actual_excess_when_intrinsic_overflow_returns() {
    use engine::game::effects::attach::attach_to;

    for return_overflow in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let baloth = scenario.add_creature(P0, "Rumbling Baloth", 4, 4).id();
        let hammer = scenario
            .add_artifact_from_oracle(P0, "Loxodon Warhammer", WARHAMMER)
            .with_subtypes(vec!["Equipment"])
            .id();
        let target = scenario
            .add_creature(P1, "Nomads en-Kor", 1, 1)
            .from_oracle_text(NOMADS_EN_KOR)
            .id();
        scenario.with_counter(target, engine::types::counter::CounterType::Plus1Plus1, 4);
        let pariah = return_overflow.then(|| {
            scenario
                .add_enchantment_from_oracle(P1, "Pariah", PARIAH)
                .with_subtypes(vec!["Aura"])
                .id()
        });
        let ram = scenario
            .add_spell_to_hand_from_oracle(P0, "Ram Through", true, RAM_THROUGH)
            .id();
        let mark = scenario
            .add_spell_to_hand_from_oracle(
                P0,
                "Gut Shot",
                true,
                "Gut Shot deals 1 damage to any target.",
            )
            .id();
        let mut runner = scenario.build();
        attach_to(runner.state_mut(), hammer, baloth);
        assert!(runner.state().objects[&baloth]
            .attachments
            .contains(&hammer));
        if let Some(pariah) = pariah {
            attach_to(runner.state_mut(), pariah, target);
            assert!(runner.state().objects[&target]
                .attachments
                .contains(&pariah));
        }
        runner.cast(mark).target_object(target).resolve();
        assert_eq!(damage_marked(&runner, target), 1);
        assert_eq!(
            runner.state().objects[&target].toughness(Reader::Outside),
            Some(5)
        );
        pass_to_redirect_seat(&mut runner, P1);
        let shield = runner.activate(target, 0).target_object(target).resolve();
        assert!(matches!(
            shield.final_waiting_for(),
            WaitingFor::Priority { player } if *player == P0
        ));
        let outcome = runner.cast(ram).target_objects(&[baloth, target]).resolve();
        assert_eq!(outcome.zone_of(ram), Zone::Graveyard);
        let records = outcome
            .state()
            .damage_dealt_this_turn
            .iter()
            .filter(|record| record.source_id == baloth)
            .map(|record| (record.target.clone(), record.amount, record.excess))
            .collect::<Vec<_>>();
        let expected = if return_overflow {
            vec![(TargetRef::Object(target), 7, 3)]
        } else {
            vec![
                (TargetRef::Object(target), 4, 0),
                (TargetRef::Player(P1), 3, 0),
            ]
        };
        assert_eq!(records.len(), expected.len());
        assert!(
            expected.iter().all(|hit| records.contains(hit)),
            "{records:?}"
        );
        let reported: Vec<_> = outcome
            .events()
            .iter()
            .filter_map(|event| match event {
                GameEvent::DamageDealt {
                    source_id,
                    target,
                    amount,
                    excess,
                    ..
                } if *source_id == baloth => Some((target.clone(), *amount, *excess)),
                _ => None,
            })
            .collect();
        assert_eq!(reported, records);
        let gains = outcome
            .events()
            .iter()
            .filter_map(|event| match event {
                GameEvent::LifeChanged {
                    player_id, amount, ..
                } if *player_id == P0 && *amount > 0 => Some(*amount),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(gains, [7]);
        assert_eq!(outcome.life_delta(P1), if return_overflow { 0 } else { -3 });
    }
}

/// T4 — the "next 2 damage" budget depletes across events: 1 of 1, then 1 of 3,
/// then the shield is spent.
#[test]
fn harms_way_budget_depletes_across_events() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P0, "Harm's Way", true, HARMS_WAY)
        .id();
    let chosen = scenario.add_creature(P1, "Chosen", 3, 3).id();
    let mut runner = scenario.build();
    install_harms_way(&mut runner, harms_way, TargetRef::Player(P1), chosen);

    let (p0, p1) = (runner.life(P0), runner.life(P1));
    deal(&mut runner, chosen, P1, TargetRef::Player(P0), 1);
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (p0, p1 - 1),
        "1 of 1 redirected"
    );
    deal(&mut runner, chosen, P1, TargetRef::Player(P0), 3);
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (p0 - 2, p1 - 2),
        "the last 1 of the budget redirects; 2 stay"
    );
    deal(&mut runner, chosen, P1, TargetRef::Player(P0), 1);
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (p0 - 3, p1 - 2),
        "the spent shield redirects nothing"
    );
}

/// T5 — "you and/or permanents you control": damage to P1's creature is not
/// redirected; damage to P0 and to P0's creature is.
#[test]
fn harms_way_covers_you_and_permanents_you_control_only() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P0, "Harm's Way", true, HARMS_WAY)
        .id();
    let chosen = scenario.add_creature(P1, "Chosen", 3, 3).id();
    let foe = scenario.add_creature(P1, "Foe", 1, 5).id();
    let ward = scenario.add_creature(P0, "Ward", 1, 5).id();
    let mut runner = scenario.build();
    install_harms_way(&mut runner, harms_way, TargetRef::Player(P1), chosen);

    let (p0, p1) = (runner.life(P0), runner.life(P1));
    deal(&mut runner, chosen, P1, TargetRef::Object(foe), 2);
    assert_eq!(
        damage_marked(&runner, foe),
        2,
        "P1's creature is not protected"
    );
    assert_eq!(runner.life(P1), p1, "nothing redirected from P1's creature");

    deal(&mut runner, chosen, P1, TargetRef::Player(P0), 1);
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (p0, p1 - 1),
        "reach guard: the shield is still live and redirects damage to P0"
    );

    deal(&mut runner, chosen, P1, TargetRef::Object(ward), 1);
    assert_eq!(
        damage_marked(&runner, ward),
        0,
        "P0's creature is protected"
    );
    assert_eq!(
        runner.life(P1),
        p1 - 2,
        "damage to P0's creature is redirected"
    );
}

/// T6 — CR 614.9: a creature recipient that left the battlefield after
/// resolution makes the redirection do nothing; the damage stays on P0.
#[test]
fn harms_way_does_nothing_when_its_creature_recipient_is_gone() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P0, "Harm's Way", true, HARMS_WAY)
        .id();
    let chosen = scenario.add_creature(P1, "Chosen", 3, 3).id();
    let dest = scenario.add_creature(P1, "Destination", 2, 5).id();
    let mut runner = scenario.build();
    install_harms_way(&mut runner, harms_way, TargetRef::Object(dest), chosen);

    engine::game::zones::move_to_zone(runner.state_mut(), dest, Zone::Graveyard, &mut Vec::new());
    let p0 = runner.life(P0);
    deal(&mut runner, chosen, P1, TargetRef::Player(P0), 3);
    assert_eq!(runner.life(P0), p0 - 3, "the redirection does nothing");
}

/// T7 — CR 514.2: an unused shield ends at cleanup; next turn the chosen source's
/// damage is not redirected and no shield remains.
#[test]
fn harms_way_expires_at_cleanup() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["P0 draw"]);
    scenario.with_library_top(P1, &["P1 draw"]);
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P0, "Harm's Way", true, HARMS_WAY)
        .id();
    let chosen = scenario.add_creature(P1, "Chosen", 3, 3).id();
    let mut runner = scenario.build();
    install_harms_way(&mut runner, harms_way, TargetRef::Player(P1), chosen);
    assert!(
        !runner.state().pending_damage_replacements.is_empty(),
        "positive guard: the shield is installed this turn"
    );

    for _ in 0..40 {
        if runner.state().active_player == P1 && runner.state().phase == Phase::PreCombatMain {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("priority passing advances into the next turn");
    }
    assert_eq!(runner.state().active_player, P1);
    assert!(
        runner.state().pending_damage_replacements.is_empty(),
        "the shield is pruned at cleanup"
    );
    let p0 = runner.life(P0);
    deal(&mut runner, chosen, P1, TargetRef::Player(P0), 3);
    assert_eq!(runner.life(P0), p0 - 3, "no redirection on a later turn");
}

fn add_white_mana(runner: &mut GameRunner) {
    for mana in [ManaType::White, ManaType::White] {
        let added = runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(mana, ObjectId(0), false, vec![]));
        assert!(
            added.is_some(),
            "the priority window accepts activation mana"
        );
    }
}

fn crusader_fixture() -> (GameRunner, ObjectId, [ObjectId; 4]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crusader = {
        let mut builder = scenario.add_creature(P0, "Zhalfirin Crusader", 2, 2);
        builder.from_oracle_text_with_keywords(&["Flanking"], ZHALFIRIN_CRUSADER);
        builder.id()
    };
    let land = scenario.add_land_from_oracle(P1, "Probe Land", "").id();
    let artifact = scenario.add_artifact_from_oracle(P1, "Probe Rock", "").id();
    let bear = scenario.add_creature(P1, "Bear", 2, 2).id();
    let walker = scenario
        .add_planeswalker_from_oracle(P1, "Probe Walker", "Jace", 3, "")
        .id();
    let mut runner = scenario.build();
    add_white_mana(&mut runner);
    (runner, crusader, [land, artifact, bear, walker])
}

/// CR 614.9 + CR 616.1f: a finite shield hosted by an activated ability also
/// leaves the new recipient's controller a choice. Jade Monolith sends the
/// redirected point to its controller while two points remain on the Crusader.
#[test]
fn partial_redirect_preserves_the_activated_shields_replacement_choice() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crusader = {
        let mut builder = scenario.add_creature(P0, "Zhalfirin Crusader", 2, 2);
        builder.from_oracle_text_with_keywords(&["Flanking"], ZHALFIRIN_CRUSADER);
        builder.id()
    };
    let jade = scenario
        .add_artifact_from_oracle(P0, "Jade Monolith", JADE_MONOLITH)
        .id();
    let wall = scenario.add_creature(P1, "Wall", 0, 5).id();
    let passage = scenario
        .add_spell_to_hand_from_oracle(P0, "Shielded Passage", true, SHIELDED_PASSAGE)
        .id();
    let strike = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Strike", true, LIGHTNING_STRIKE)
        .id();
    let mut runner = scenario.build();
    runner.cast(passage).target_object(wall).resolve();
    add_white_mana(&mut runner);
    runner.activate(crusader, 0).target_object(wall).resolve();
    assert!(runner.state().objects[&crusader]
        .replacement_definitions
        .iter_all()
        .any(|definition| {
            matches!(
                definition.shield_kind,
                engine::types::ability::ShieldKind::Redirection {
                    amount: engine::types::ability::PreventionAmount::Next(1),
                    ..
                }
            )
        }));
    assert!(runner
        .state_mut()
        .add_mana_to_pool(
            P0,
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![])
        )
        .is_some());

    let life_before = runner.life(P0);
    let _ = runner.cast(strike).target_object(crusader).commit();
    let response = runner.activate(jade, 0).target_object(wall).resolve();
    choose_source(&mut runner, response.final_waiting_for(), strike);
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();

    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = &runner.state().waiting_for
    else {
        panic!("the Crusader's redirected damage must ask P1 to order Jade and Passage");
    };
    assert_eq!(*player, P1);
    assert_eq!(candidates.len(), 2);
    assert_eq!(damage_marked(&runner, crusader), 0);
    assert_eq!(runner.life(P0), life_before);
    let index = candidates
        .iter()
        .position(|candidate| candidate.description == "One-shot damage replacement")
        .expect("P1 is offered Jade Monolith's replacement");
    let result = runner.act(GameAction::ChooseReplacement { index }).unwrap();

    assert_eq!(runner.life(P0), life_before - 1);
    assert_eq!(damage_marked(&runner, wall), 0);
    assert_eq!(runner.state().objects[&crusader].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&strike].zone, Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert!(result.events.iter().any(|event| matches!(
        event,
        GameEvent::DamageDealt {
            source_id,
            target: TargetRef::Object(id),
            amount: 2,
            ..
        } if *source_id == strike && *id == crusader
    )));
}

/// T8 — Zhalfirin Crusader (U4) through activation: its "any target" recipient
/// slot offers the CR 115.4 domain only, and choosing a player moves 1 of the
/// next damage dealt to the Crusader to that player.
#[test]
fn zhalfirin_crusader_redirects_one_damage_to_any_target() {
    let (mut runner, crusader, [land, artifact, bear, walker]) = crusader_fixture();
    runner
        .act(GameAction::ActivateAbility {
            source_id: crusader,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activation reaches target selection");
    let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for else {
        panic!(
            "Zhalfirin Crusader must ask for its target, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(target_slots.len(), 1, "exactly one redirect-recipient slot");
    let legal = &target_slots[0].legal_targets;
    for positive in [
        TargetRef::Player(P0),
        TargetRef::Player(P1),
        TargetRef::Object(bear),
        TargetRef::Object(walker),
    ] {
        assert!(
            legal.contains(&positive),
            "{positive:?} is a legal 'any target': {legal:?}"
        );
    }
    for negative in [TargetRef::Object(land), TargetRef::Object(artifact)] {
        assert!(
            !legal.contains(&negative),
            "CR 115.4 — {negative:?} is not a legal 'any target': {legal:?}"
        );
    }

    let (mut runner, crusader, [_, _, bear, _]) = crusader_fixture();
    runner.activate(crusader, 0).target_player(P1).resolve();
    let p1 = runner.life(P1);
    deal(&mut runner, bear, P1, TargetRef::Object(crusader), 2);
    assert_eq!(
        runner.state().objects[&crusader].zone,
        Zone::Battlefield,
        "the Crusader survives"
    );
    assert_eq!(
        damage_marked(&runner, crusader),
        1,
        "1 of 2 stays on the Crusader"
    );
    assert_eq!(runner.life(P1), p1 - 1, "1 is dealt to the chosen player");

    // Negative sibling: the en-Kor text keeps its typed "target creature you
    // control" recipient; positive guard is the same `ChosenTarget` recipient.
    let nomads = parse_oracle_text(
        NOMADS_EN_KOR,
        "Nomads en-Kor",
        &[],
        &["Creature".into()],
        &[],
    );
    let effect = nomads
        .abilities
        .iter()
        .find(|ability| matches!(ability.kind, AbilityKind::Activated))
        .map(|ability| ability.effect.as_ref())
        .expect("Nomads en-Kor has an activated ability");
    assert!(
        matches!(
            effect,
            Effect::CreateDamageReplacement {
                redirect_to: Some(DamageRedirectTarget::ChosenTarget),
                redirect_object_filter: Some(TargetFilter::Typed(typed)),
                ..
            } if typed.controller == Some(ControllerRef::You)
        ),
        "Nomads en-Kor keeps its typed creature-you-control recipient: {effect:?}"
    );
}

/// T13 — route SHAPE (labelled): Harm's Way is one spell ability whose effect is
/// the redirection, and no static replacement stub claims the line. Reverting
/// the direct spell route leaves the detail-less `DamageDone` replacement.
#[test]
fn harms_way_routes_to_a_spell_redirection_not_a_static_stub() {
    let parsed = parse_oracle_text(HARMS_WAY, "Harm's Way", &[], &["Instant".into()], &[]);
    let spells: Vec<_> = parsed
        .abilities
        .iter()
        .filter(|ability| matches!(ability.kind, AbilityKind::Spell))
        .collect();
    assert_eq!(
        spells.len(),
        1,
        "exactly one spell ability: {:?}",
        parsed.abilities
    );
    assert!(
        matches!(
            spells[0].effect.as_ref(),
            Effect::CreateDamageReplacement {
                redirect_to: Some(DamageRedirectTarget::ChosenTarget),
                redirect_object_filter: Some(TargetFilter::Any),
                ..
            }
        ),
        "Harm's Way must be a chosen-target redirection: {:?}",
        spells[0].effect
    );
    assert!(
        parsed.replacements.is_empty(),
        "no static replacement stub claims the line: {:?}",
        parsed.replacements
    );
}

const MENDING_HANDS: &str =
    "Prevent the next 4 damage that would be dealt to any target this turn.";
const SAFE_PASSAGE: &str =
    "Prevent all damage that would be dealt to you and creatures you control this turn.";

fn assert_redirect_damage_choice(
    runner: &GameRunner,
    chooser: PlayerId,
    dealer: ObjectId,
    incarnation: u64,
    recipient: TargetRef,
    amount: u32,
) {
    use engine::types::proposed_event::ProposedEvent;
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player, candidate_count: 2, .. } if player == chooser
        ),
        "expected {chooser:?} to order damage replacements, got {:?}",
        runner.state().waiting_for
    );
    let proposed = &runner
        .state()
        .pending_replacement
        .as_ref()
        .expect("the prompt owns a damage proposal")
        .proposed;
    assert!(
        matches!(proposed, ProposedEvent::Damage {
        source_id, source_incarnation: Some(pin), target, amount: proposed_amount, ..
    } if *source_id == dealer && *pin == incarnation && *target == recipient && *proposed_amount == amount),
        "unexpected parked damage at {recipient:?}: {proposed:?}"
    );
}

/// CR 101.4 + CR 510.2 + CR 616.1: while P2's choice is parked, probing the
/// unstarted P3 leg must discover that its capped share actually asks P1.
#[test]
fn partial_redirect_combat_finds_earlier_chooser_while_later_choice_is_parked() {
    use engine::types::game_state::PendingCombatLegProgress;
    use engine::types::proposed_event::ProposedEvent;

    const P2: PlayerId = PlayerId(2);
    const P3: PlayerId = PlayerId(3);
    let mut scenario = GameScenario::new_n_player(4, 0);
    scenario.at_phase(Phase::PreCombatMain);
    let hits_p2 = scenario.add_creature(P0, "First attacker", 3, 3).id();
    let hits_p3 = scenario.add_creature(P0, "Second attacker", 3, 3).id();
    let wall = scenario.add_creature(P1, "Wall", 0, 5).id();
    let passages = [0, 1].map(|_| {
        scenario
            .add_spell_to_hand_from_oracle(P1, "Shielded Passage", true, SHIELDED_PASSAGE)
            .id()
    });
    let hands = scenario
        .add_spell_to_hand_from_oracle(P2, "Mending Hands", true, MENDING_HANDS)
        .id();
    let safe = scenario
        .add_spell_to_hand_from_oracle(P2, "Safe Passage", true, SAFE_PASSAGE)
        .id();
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P3, "Harm's Way", true, HARMS_WAY)
        .id();
    let mut runner = scenario.build();
    // Set up the pre-combat priority windows. Every shield is installed by
    // casting and resolving its real spell, without injecting a replacement.
    let give_priority = |runner: &mut GameRunner, player| {
        assert!(runner.state().stack.is_empty());
        runner.state_mut().priority_player = player;
        runner.state_mut().waiting_for = WaitingFor::Priority { player };
    };
    for passage in passages {
        give_priority(&mut runner, P1);
        assert_eq!(
            runner
                .cast(passage)
                .target_object(wall)
                .resolve()
                .zone_of(passage),
            Zone::Graveyard
        );
    }
    give_priority(&mut runner, P2);
    assert_eq!(
        runner
            .cast(hands)
            .target_player(P2)
            .resolve()
            .zone_of(hands),
        Zone::Graveyard
    );
    give_priority(&mut runner, P2);
    assert_eq!(runner.cast(safe).resolve().zone_of(safe), Zone::Graveyard);
    give_priority(&mut runner, P3);
    let cast = runner.cast(harms_way).target_object(wall).resolve();
    assert!(
        matches!(cast.final_waiting_for(), WaitingFor::DamageSourceChoice { player, options, .. }
        if *player == P3 && options.contains(&hits_p3))
    );
    runner
        .act(GameAction::ChooseDamageSource { source: hits_p3 })
        .unwrap();

    let pins = [hits_p2, hits_p3].map(|attacker| runner.state().objects[&attacker].incarnation);
    let lives = [P2, P3].map(|player| runner.life(player));
    let mut declared = false;
    for _ in 0..96 {
        match runner.state().waiting_for {
            WaitingFor::ReplacementChoice { .. } => break,
            WaitingFor::DeclareAttackers { player: P0, .. } => {
                assert!(!declared);
                declared = true;
                runner
                    .declare_attackers(&[
                        (hits_p2, AttackTarget::Player(P2)),
                        (hits_p3, AttackTarget::Player(P3)),
                    ])
                    .unwrap();
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).unwrap();
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            ref other => panic!("unexpected combat prompt before the split: {other:?}"),
        }
    }
    assert!(declared);
    assert_redirect_damage_choice(&runner, P1, hits_p3, pins[1], TargetRef::Object(wall), 2);
    let parked = runner
        .state()
        .pending_combat_lifelink
        .as_ref()
        .and_then(|batch| batch.replacement.as_ref())
        .expect("combat is parked in replacement");
    assert!(
        parked.resolved.iter().any(|leg| matches!(
            leg,
            PendingCombatLegProgress::AwaitingChoice { chooser: P2, parked: Some(choice) }
                if matches!(choice.pending.proposed, ProposedEvent::Damage {
                    source_id, target: TargetRef::Player(P2), amount: 3, ..
                } if source_id == hits_p2)
        )),
        "P2's real outstanding choice must already be parked behind P1"
    );
    assert_eq!([P2, P3].map(|player| runner.life(player)), lives);
    assert_eq!(damage_marked(&runner, wall), 0);

    let mut runner = reload_redirect(&runner);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    assert_redirect_damage_choice(&runner, P2, hits_p2, pins[0], TargetRef::Player(P2), 3);
    assert_eq!([P2, P3].map(|player| runner.life(player)), lives);
    let outcome = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    assert_eq!([runner.life(P2), runner.life(P3)], [lives[0], lives[1] - 1]);
    assert_eq!(damage_marked(&runner, wall), 0);
    let dealt: Vec<_> = outcome
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                source_incarnation,
                target,
                amount,
                is_combat: true,
                ..
            } => Some((*source_id, *source_incarnation, target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(dealt, [(hits_p3, Some(pins[1]), TargetRef::Player(P3), 1)]);
}

/// CR 614.9 + CR 616.1f: the redirected share asks its new affected player
/// again, keeping the original source and the owed remainder through both saves.
#[test]
fn partial_redirect_reopens_order_at_changed_recipient_after_load() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let crusader = scenario
        .add_creature(P0, "Zhalfirin Crusader", 2, 2)
        .from_oracle_text_with_keywords(&["Flanking"], ZHALFIRIN_CRUSADER)
        .id();
    let jade = scenario
        .add_artifact_from_oracle(P0, "Jade Monolith", JADE_MONOLITH)
        .id();
    let wall = scenario.add_creature(P1, "Wall", 0, 5).id();
    let passage = scenario
        .add_spell_to_hand_from_oracle(P0, "Shielded Passage", true, SHIELDED_PASSAGE)
        .id();
    let player_shields = [0, 1].map(|_| {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Mending Hands", true, MENDING_HANDS)
            .id()
    });
    let strike = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Strike", true, LIGHTNING_STRIKE)
        .id();
    let mut runner = scenario.build();
    for hands in player_shields {
        assert_eq!(
            runner
                .cast(hands)
                .target_player(P0)
                .resolve()
                .zone_of(hands),
            Zone::Graveyard
        );
    }
    assert_eq!(
        runner
            .cast(passage)
            .target_object(wall)
            .resolve()
            .zone_of(passage),
        Zone::Graveyard
    );
    add_white_mana(&mut runner);
    runner.activate(crusader, 0).target_object(wall).resolve();
    assert!(runner
        .state_mut()
        .add_mana_to_pool(
            P0,
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        )
        .is_some());
    let life_before = runner.life(P0);
    let _ = runner.cast(strike).target_object(crusader).commit();
    let pin = runner.state().objects[&strike].incarnation;
    let response = runner.activate(jade, 0).target_object(wall).resolve();
    choose_source(&mut runner, response.final_waiting_for(), strike);
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    assert_redirect_damage_choice(&runner, P1, strike, pin, TargetRef::Object(wall), 1);

    let mut runner = reload_redirect(&runner);
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!("loading must restore P1's first replacement choice");
    };
    let jade_index = candidates
        .iter()
        .position(|candidate| candidate.description == "One-shot damage replacement")
        .expect("Jade Monolith competes with the creature's Shielded Passage");
    let first = runner
        .act(GameAction::ChooseReplacement { index: jade_index })
        .unwrap();
    assert_redirect_damage_choice(&runner, P0, strike, pin, TargetRef::Player(P0), 1);
    assert!(first
        .events
        .iter()
        .all(|event| !matches!(event, GameEvent::DamageDealt { .. })));
    assert_eq!(runner.life(P0), life_before);
    assert_eq!(damage_marked(&runner, crusader), 0);
    assert_eq!(damage_marked(&runner, wall), 0);

    let mut runner = reload_redirect(&runner);
    assert_redirect_damage_choice(&runner, P0, strike, pin, TargetRef::Player(P0), 1);
    let result = runner
        .act(GameAction::ChooseReplacement { index: 1 })
        .unwrap();
    assert_eq!(runner.life(P0), life_before);
    assert_eq!(damage_marked(&runner, wall), 0);
    assert_eq!(runner.state().objects[&crusader].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&strike].zone, Zone::Graveyard);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    let strikes: Vec<_> = result
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                source_incarnation,
                target,
                amount,
                is_combat: false,
                ..
            } => Some((*source_id, *source_incarnation, target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(
        strikes,
        [(strike, Some(pin), TargetRef::Object(crusader), 2)]
    );
    let prevented: Vec<_> = result
        .events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented { target, amount, .. } => Some((target.clone(), *amount)),
            _ => None,
        })
        .collect();
    assert_eq!(prevented, [(TargetRef::Player(P0), 1)]);
}

/// CR 614.6 + CR 120.4b + CR 603.2c: damage redirected back to its original
/// recipient is still one simultaneous occurrence for a source-led trigger.
#[test]
fn partial_redirect_converging_damage_triggers_once_per_source_and_recipient() {
    use engine::game::effects::attach::attach_to;

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let obliterator = scenario
        .add_creature(P1, "Phyrexian Obliterator", 5, 5)
        .from_oracle_text_with_keywords(
            &["Trample"],
            "Trample\nWhenever a source deals damage to this creature, that source's controller sacrifices that many permanents of their choice.",
        )
        .id();
    let pariah = scenario
        .add_enchantment_from_oracle(P1, "Pariah", PARIAH)
        .with_subtypes(vec!["Aura"])
        .id();
    let jade = scenario
        .add_artifact_from_oracle(P1, "Jade Monolith", JADE_MONOLITH)
        .id();
    let wall = scenario.add_creature(P1, "Wall", 0, 7).id();
    let passage = scenario
        .add_spell_to_hand_from_oracle(P1, "Shielded Passage", true, SHIELDED_PASSAGE)
        .id();
    let strike = scenario
        .add_spell_to_hand_from_oracle(P0, "Lightning Strike", true, LIGHTNING_STRIKE)
        .id();
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P1, "Harm's Way", true, HARMS_WAY)
        .id();
    let fodder = [0; 4].map(|_| scenario.add_vanilla(P0, 1, 1));
    let mut runner = scenario.build();
    let choose_strike = |runner: &mut GameRunner, wait: &WaitingFor| {
        let WaitingFor::DamageSourceChoice {
            player: P1,
            options,
            ..
        } = wait
        else {
            panic!("P1 should choose the response's damage source, got {wait:?}");
        };
        assert!(options.contains(&strike));
        runner
            .act(GameAction::ChooseDamageSource { source: strike })
            .unwrap();
    };
    attach_to(runner.state_mut(), pariah, obliterator);
    assert!(runner.state().objects[&obliterator]
        .attachments
        .contains(&pariah));
    runner.act(GameAction::PassPriority).unwrap();
    assert_eq!(
        runner
            .cast(passage)
            .target_object(wall)
            .resolve()
            .zone_of(passage),
        Zone::Graveyard
    );
    let _ = runner.cast(strike).target_object(obliterator).commit();
    runner.act(GameAction::PassPriority).unwrap();
    let response = runner.cast(harms_way).target_object(wall).resolve();
    choose_strike(&mut runner, response.final_waiting_for());
    runner.act(GameAction::PassPriority).unwrap();
    assert!(runner
        .state_mut()
        .add_mana_to_pool(
            P1,
            ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]),
        )
        .is_some());
    let response = runner.activate(jade, 0).target_object(wall).resolve();
    choose_strike(&mut runner, response.final_waiting_for());
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    let WaitingFor::ReplacementChoice {
        player: P1,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Wall's controller must choose between Jade Monolith and Shielded Passage");
    };
    assert_eq!(candidates.len(), 2);
    let jade_index = candidates
        .iter()
        .position(|candidate| candidate.description == "One-shot damage replacement")
        .expect("Jade Monolith competes with the prevention on Wall");
    let before = runner.state().pending_replacement.as_ref().unwrap();
    assert!(matches!(
        before.proposed,
        engine::types::proposed_event::ProposedEvent::Damage { source_id, target: TargetRef::Object(object), amount: 2, .. }
            if source_id == strike && object == wall
    ));
    let source_incarnation = Some(runner.state().objects[&strike].incarnation);
    let target_incarnation = Some(runner.state().objects[&obliterator].incarnation);
    let recipient = TargetRef::Object(obliterator);
    for (index, expected) in [(jade_index, 3), (1 - jade_index, 1)] {
        let mut branch = reload_redirect(&runner);
        let result = branch.act(GameAction::ChooseReplacement { index }).unwrap();
        assert_eq!(branch.state().objects[&strike].zone, Zone::Graveyard);
        assert_eq!(damage_marked(&branch, wall), 0);
        assert_eq!(damage_marked(&branch, obliterator), expected);
        let recorded: Vec<_> = branch
            .state()
            .damage_dealt_this_turn
            .iter()
            .filter(|record| record.source_id == strike)
            .map(|record| {
                (
                    record.target.clone(),
                    record.amount,
                    record.source_incarnation,
                    record.target_incarnation,
                )
            })
            .collect();
        let reported: Vec<_> = result
            .events
            .iter()
            .filter_map(|event| match event {
                GameEvent::DamageDealt {
                    source_id,
                    target,
                    amount,
                    source_incarnation,
                    target_incarnation,
                    ..
                } if *source_id == strike => Some((
                    target.clone(),
                    *amount,
                    *source_incarnation,
                    *target_incarnation,
                )),
                _ => None,
            })
            .collect();
        assert_eq!(
            recorded,
            [(
                recipient.clone(),
                expected,
                source_incarnation,
                target_incarnation
            )]
        );
        assert_eq!(reported, recorded);
        assert!(
            matches!(branch.state().waiting_for, WaitingFor::Priority { .. }),
            "unexpected wait {:?}",
            branch.state().waiting_for
        );
        assert_eq!(
            branch.state().stack.len(),
            1,
            "expected one Obliterator trigger"
        );
        let entry = branch.state().stack.back().unwrap();
        assert!(matches!(&entry.kind,
            StackEntryKind::TriggeredAbility { source_id, trigger_event: Some(GameEvent::DamageDealt { amount, source_id: damage_source, target, .. }), .. }
                if *source_id == obliterator && *damage_source == strike && *target == recipient && *amount == expected));

        branch.act(GameAction::PassPriority).unwrap();
        branch.act(GameAction::PassPriority).unwrap();
        let WaitingFor::EffectZoneChoice {
            player: P0,
            source_id,
            count,
            cards,
            effect_kind: engine::types::ability::EffectKind::Sacrifice,
            ..
        } = &branch.state().waiting_for
        else {
            panic!(
                "P0 should receive the only sacrifice choice, got {:?}",
                branch.state().waiting_for
            );
        };
        assert_eq!((*source_id, *count), (obliterator, expected as usize));
        assert!(fodder.iter().all(|id| cards.contains(id)));
        let (sacrificed, kept) = fodder.split_at(expected as usize);
        branch
            .act(GameAction::SelectCards {
                cards: sacrificed.to_vec(),
            })
            .unwrap();
        assert!(sacrificed
            .iter()
            .all(|id| branch.state().objects[id].zone == Zone::Graveyard));
        assert!(kept
            .iter()
            .all(|id| branch.state().objects[id].zone == Zone::Battlefield));
        assert!(branch.state().stack.is_empty());
        assert!(matches!(
            branch.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
    }
}

/// CR 120.4c + CR 120.3d: one hit gives one placement, even after redirection
/// divided its amount. Choosing the doubler first puts (3 × 2) + 1 counters.
#[test]
fn partial_redirect_converging_infect_offers_one_result_choice_after_reload() {
    use engine::types::counter::CounterType;
    use engine::types::proposed_event::{CounterPlacement, ProposedEvent};

    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let elf = scenario.add_creature(P0, "Glistener Elf", 1, 1)
        .from_oracle_text_with_keywords(&["Infect"], "Infect (This creature deals damage to creatures in the form of -1/-1 counters and to players in the form of poison counters.)")
        .id();
    scenario.with_counter(elf, CounterType::Plus1Plus1, 2);
    let target = scenario.add_vanilla(P1, 0, 10);
    let doubler = scenario
        .add_enchantment_from_oracle(P1, "Doubling Season", DOUBLING_SEASON)
        .id();
    let constrictor = scenario
        .add_creature(P1, "Winding Constrictor", 2, 3)
        .from_oracle_text(CONSTRICTOR)
        .id();
    let harms_way = scenario
        .add_spell_to_hand_from_oracle(P1, "Harm's Way", true, HARMS_WAY)
        .id();
    let prey = scenario
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let mut runner = scenario.build();
    pass_to_redirect_seat(&mut runner, P1);
    let shield = runner.cast(harms_way).target_object(target).resolve();
    assert!(matches!(shield.final_waiting_for(),
        WaitingFor::DamageSourceChoice { player: P1, options, .. } if options.contains(&elf)));
    runner
        .act(GameAction::ChooseDamageSource { source: elf })
        .unwrap();
    pass_to_redirect_seat(&mut runner, P0);
    let source_incarnation = Some(runner.state().objects[&elf].incarnation);
    let target_incarnation = Some(runner.state().objects[&target].incarnation);
    let fight = runner.cast(prey).target_objects(&[elf, target]).resolve();
    let mut events = fight.events().to_vec();
    let mut runner = reload_redirect(&runner);
    let WaitingFor::ReplacementChoice {
        player: P1,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "P1 should order both counter replacements, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(candidates.len(), 2);
    assert!(candidates
        .iter()
        .any(|candidate| candidate.source_id == constrictor));
    let index = candidates
        .iter()
        .position(|candidate| candidate.source_id == doubler)
        .unwrap();
    let pending = runner.state().pending_replacement.as_ref().unwrap();
    assert!(
        matches!(&pending.proposed,
        ProposedEvent::AddCounter { placement: CounterPlacement::Object { object_id, counter_type: CounterType::Minus1Minus1, .. }, count: 3, .. }
            if *object_id == target),
        "expected a single result for all three damage: {:?}",
        pending.proposed
    );
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .unwrap()
            .events,
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the other replacement should apply without a second choice, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().objects[&prey].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&target].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&target]
            .counters(Reader::Outside)
            .get(&CounterType::Minus1Minus1),
        Some(&7)
    );
    assert_eq!(damage_marked(&runner, target), 0);
    let hits: Vec<_> = runner
        .state()
        .damage_dealt_this_turn
        .iter()
        .map(|record| {
            (
                record.source_id,
                record.target.clone(),
                record.amount,
                record.source_incarnation,
                record.target_incarnation,
            )
        })
        .collect();
    assert_eq!(
        hits,
        [(
            elf,
            TargetRef::Object(target),
            3,
            source_incarnation,
            target_incarnation
        )]
    );
    let reported: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target,
                amount,
                source_incarnation,
                target_incarnation,
                ..
            } => Some((
                *source_id,
                target.clone(),
                *amount,
                *source_incarnation,
                *target_incarnation,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(reported, hits);
}

/// CR 120.4b + CR 701.14a: redirected fight damage from two sources stays
/// distinct at the common recipient, even when one source's portions converge.
#[test]
fn partial_redirect_converges_only_damage_from_the_same_fight_source() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_vanilla(P0, 5, 5);
    let defender = scenario.add_vanilla(P1, 2, 10);
    let p0_shield = scenario
        .add_spell_to_hand_from_oracle(P0, "Harm's Way", true, HARMS_WAY)
        .id();
    let p1_shield = scenario
        .add_spell_to_hand_from_oracle(P1, "Harm's Way", true, HARMS_WAY)
        .id();
    let prey = scenario
        .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
        .id();
    let mut runner = scenario.build();
    let shield = runner.cast(p0_shield).target_object(defender).resolve();
    choose_source(&mut runner, shield.final_waiting_for(), defender);
    pass_to_redirect_seat(&mut runner, P1);
    let shield = runner.cast(p1_shield).target_object(defender).resolve();
    assert!(matches!(shield.final_waiting_for(),
        WaitingFor::DamageSourceChoice { player: P1, options, .. } if options.contains(&attacker)));
    runner
        .act(GameAction::ChooseDamageSource { source: attacker })
        .unwrap();
    pass_to_redirect_seat(&mut runner, P0);
    let fight = runner
        .cast(prey)
        .target_objects(&[attacker, defender])
        .resolve();
    assert_eq!(fight.zone_of(prey), Zone::Graveyard);
    assert_eq!(
        fight.state().objects[&defender].damage_marked(Reader::Outside),
        7
    );
    assert_eq!(
        fight.state().objects[&attacker].damage_marked(Reader::Outside),
        0
    );
    let mut hits: Vec<_> = fight
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Object(object),
                amount,
                ..
            } if *object == defender => Some((*source_id, *amount)),
            _ => None,
        })
        .collect();
    hits.sort_unstable_by_key(|(_, amount)| *amount);
    assert_eq!(hits, [(defender, 2), (attacker, 5)]);
}

/// CR 608.2c + CR 614.9 + CR 700.1: Nomads redirects one point of the first
/// hit to itself. That hit and the second damage instruction are still two
/// events, each for two damage from the same spell to the same creature.
#[test]
fn redirect_does_not_combine_successive_hits_from_the_same_spell() {
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::types::counter::CounterType;

    let db = crate::support::shared_card_db().expect("Unite the Coalition needs the card export");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nomads = scenario.add_real_card(P0, "Nomads en-Kor", Zone::Battlefield, db);
    let unite = scenario.add_real_card(P0, "Unite the Coalition", Zone::Hand, db);
    scenario.with_counter(nomads, CounterType::Plus1Plus1, 5);
    scenario.with_library_top(P0, &["Card A", "Card B", "Card C"]);
    scenario.with_library_top(P1, &["Card D", "Card E", "Card F"]);
    let mut runner = scenario.build();
    let activation = runner.activate(nomads, 0).target_object(nomads).resolve();
    assert!(matches!(
        activation.final_waiting_for(),
        WaitingFor::Priority { player: P0 }
    ));
    assert!(runner.state().objects[&nomads]
        .replacement_definitions
        .iter_all()
        .any(|shield| !shield.is_consumed));
    for color in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
        ManaType::Colorless,
    ] {
        assert!(runner
            .state_mut()
            .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]))
            .is_some());
    }

    // Mode 3 deals two damage to any target, mode 1 makes a player draw a card.
    let result = runner
        .cast(unite)
        .modes(&[3, 3, 1, 1, 1])
        .target_objects(&[nomads, nomads])
        .target_players(&[P0, P0, P0])
        .resolve();
    assert_eq!(result.zone_of(unite), Zone::Graveyard);
    assert_eq!(result.zone_of(nomads), Zone::Battlefield);
    assert_eq!(result.hand_drawn(P0), 3);
    assert_eq!(
        result.state().objects[&nomads].damage_marked(Reader::Outside),
        4
    );
    assert!(result.state().objects[&nomads]
        .replacement_definitions
        .iter_all()
        .all(|shield| shield.is_consumed));
    let hits: Vec<_> = result
        .events()
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Object(object),
                amount,
                ..
            } if *source_id == unite && *object == nomads => Some(*amount),
            _ => None,
        })
        .collect();
    let recorded: Vec<_> = result
        .state()
        .damage_dealt_this_turn
        .iter()
        .filter(|record| record.source_id == unite && record.target == TargetRef::Object(nomads))
        .map(|record| record.amount)
        .collect();
    assert_eq!(hits, [2, 2]);
    assert_eq!(recorded, hits);
}

mod finite_allocation {
    use super::*;
    use engine::ai_support::{apply_ai_action_proposal, AiDecisionContract, AiProposalApplication};
    use engine::game::engine::{apply, apply_with_rejection};
    use engine::game::interaction::{
        bind_interaction_authority, derive_viewer_interaction, project_amount_assignment_controls,
        resolve_interaction_response, submit_interaction,
    };
    use engine::game::scenario_db::GameScenarioDbExt;
    use engine::game::visibility::{filter_state_for_unseated_viewer, filter_state_for_viewer};
    use engine::types::ability::{
        DamageTargetFilter, DamageTargetPlayerScope, PreventionAmount, ShieldKind,
        TargetRef::{Object, Player},
    };
    use engine::types::counter::CounterType;
    use engine::types::game_state::{
        DamageOption, DamageRow, DistributionScope, GameState, PreventedDamageEntry,
        ReplacementChoiceKind,
    };
    use engine::types::identifiers::{ObjectIncarnationRef, ReplacementContinuationId};
    use engine::types::interaction::{
        AmountAssignment, InteractionActionCode, InteractionChoiceId,
        InteractionOpportunityResponse, InteractionPresentationSurface as Surface,
        InteractionResponse, InteractionRoleCode, InteractionSessionId, InteractionSubmission,
    };

    const P2: PlayerId = PlayerId(2);

    fn board(players: u8) -> GameScenario {
        let mut scenario = GameScenario::new_n_player(players, 42);
        scenario.at_phase(Phase::PreCombatMain);
        for (seat, color) in [(P0, ManaType::Red), (P1, ManaType::White)] {
            scenario.with_mana_pool(
                seat,
                vec![ManaUnit::new(color, ObjectId(0), false, vec![]); 4],
            );
        }
        scenario
    }

    fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
        s.add_real_card(
            player,
            name,
            zone,
            crate::support::shared_card_db().expect("integration card database"),
        )
    }

    fn angels(s: &mut GameScenario) -> [ObjectId; 2] {
        std::array::from_fn(|_| card(s, P1, "Serra Angel", Zone::Battlefield))
    }

    fn shields<const N: usize>(s: &mut GameScenario) -> [ObjectId; N] {
        std::array::from_fn(|_| card(s, P1, "Harm's Way", Zone::Hand))
    }

    // CR 601.2c + CR 609.7a. Target on cast, name the actual stack spell or permanent
    // on resolution. Stop before passing priority on the underlying instruction.
    fn protect(r: &mut GameRunner, way: ObjectId, destination: TargetRef, source: ObjectId) {
        protect_as(r, P1, way, destination, source);
    }

    fn protect_as(
        r: &mut GameRunner,
        actor: PlayerId,
        way: ObjectId,
        destination: TargetRef,
        source: ObjectId,
    ) {
        pass_to_redirect_seat(r, actor);
        let cast = r.cast(way);
        let result = match destination {
            Player(seat) => cast.target_player(seat).resolve(),
            Object(id) => cast.target_object(id).resolve(),
        };
        assert!(
            matches!(result.final_waiting_for(),
                WaitingFor::DamageSourceChoice { player, options, .. } if *player == actor && options.contains(&source)
            ),
            "source {source:?} missing from {:?}",
            result.final_waiting_for()
        );
        *r = reload_redirect(r);
        r.act(GameAction::ChooseDamageSource { source }).unwrap();
        assert_eq!(r.state().objects[&way].zone, Zone::Graveyard);
        assert!(
            matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == r.state().active_player)
        );
    }

    // Pass only on the top stack entry. The scenario resolution driver may answer
    // distributions on its own, which would hide the very pause under test.
    fn resolve_top(r: &mut GameRunner) -> Vec<GameEvent> {
        let depth = r.state().stack.len();
        assert!(depth > 0);
        let mut events = Vec::new();
        for _ in 0..r.state().players.len() {
            events.extend(r.act(GameAction::PassPriority).unwrap().events);
            if r.state().stack.len() < depth
                || !matches!(r.state().waiting_for, WaitingFor::Priority { .. })
            {
                return events;
            }
        }
        panic!("priority passed without resolving the stack entry");
    }

    fn budgets(state: &GameState) -> Vec<u32> {
        state
            .pending_damage_replacements
            .iter()
            .filter_map(|def| match def.shield_kind {
                ShieldKind::Redirection {
                    amount: PreventionAmount::Next(n),
                    ..
                } if !def.is_consumed => Some(n),
                _ => None,
            })
            .collect()
    }

    fn bind(r: &mut GameRunner) {
        bind_interaction_authority(r.state_mut(), InteractionSessionId("redirect".into())).unwrap();
    }

    fn paused(
        r: &mut GameRunner,
        source: ObjectId,
        creatures: &[ObjectId],
        remaining: &[u32],
    ) -> Vec<GameEvent> {
        let events = resolve_top(r);
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::DamageDealt { .. })));
        bind(r);
        let prompt = r.state().waiting_for.clone();
        *r = reload_redirect(r);
        let state = r.state();
        assert_eq!(state.waiting_for, prompt);
        assert_eq!(budgets(state), remaining);
        assert_eq!(r.life(P0), 20);
        for id in creatures {
            assert_eq!(state.objects[id].zone, Zone::Battlefield);
            assert_eq!(damage_marked(r, *id), 0);
        }
        assert!(!state
            .damage_dealt_this_turn
            .iter()
            .any(|hit| hit.source_id == source));
        let pending = state
            .active_ability_continuation()
            .expect("park the simultaneous instruction");
        assert!(matches!(
            pending.chain.effect,
            Effect::ResumeDamageBatch { .. }
        ));
        assert!(pending
            .chain
            .context
            .parked_damage_batch
            .as_ref()
            .unwrap()
            .redirect
            .is_some());
        events
    }

    fn rows(state: &GameState, to: TargetRef) -> &[DamageRow] {
        rows_for(state, P1, to)
    }

    fn rows_for(state: &GameState, actor: PlayerId, to: TargetRef) -> &[DamageRow] {
        let WaitingFor::DistributeAmong {
            player,
            total: 2,
            targets,
            scope: DistributionScope::DamageReplacement { destination, rows },
            ..
        } = &state.waiting_for
        else {
            panic!(
                "expected {actor:?} to allocate the shared shield, got {:?}",
                state.waiting_for
            );
        };
        assert_eq!(*player, actor);
        assert_eq!(destination, &to);
        assert!(rows.len() >= 2);
        assert!(targets.iter().eq(rows.iter().map(|row| &row.recipient)));
        assert!(rows
            .windows(2)
            .all(|pair| pair[0].occurrence < pair[1].occurrence));
        for row in rows {
            assert!(row.incoming > 0);
            assert_eq!(row.max, row.incoming.min(2));
        }
        rows
    }

    fn original_rows(
        state: &GameState,
        to: TargetRef,
        source: ObjectId,
        victims: &[ObjectId],
        amount: u32,
    ) {
        let offered = rows(state, to);
        assert_eq!(offered.len(), victims.len());
        for id in victims {
            let row = offered
                .iter()
                .find(|row| row.recipient == Object(*id))
                .expect("one row per victim");
            assert_eq!(row.source, Some(source));
            assert_eq!(row.origin, row.recipient);
            assert!(row.via.is_empty());
            assert_eq!(row.incoming, amount);
        }
    }

    fn operation(state: &GameState, select: impl Fn(&DamageOption) -> bool) -> usize {
        operation_for(state, P1, select)
    }

    fn operation_for(
        state: &GameState,
        actor: PlayerId,
        select: impl Fn(&DamageOption) -> bool,
    ) -> usize {
        operation_by_source(state, actor, |_, op| select(op))
    }

    fn operation_by_source(
        state: &GameState,
        actor: PlayerId,
        select: impl Fn(ObjectId, &DamageOption) -> bool,
    ) -> usize {
        let WaitingFor::ReplacementChoice {
            player,
            kind: ReplacementChoiceKind::DamageBatch,
            candidates,
            candidate_count,
            last_applied_decides: false,
            remember_identity: None,
        } = &state.waiting_for
        else {
            panic!("expected joint ordering, got {:?}", state.waiting_for);
        };
        assert_eq!(*player, actor);
        assert_eq!(*candidate_count, candidates.len());
        assert!(state.pending_replacement.is_none());
        let mut matches = candidates
            .iter()
            .enumerate()
            .filter(|(_, c)| select(c.source_id, c.damage.as_deref().unwrap()));
        let index = matches.next().expect("required operation").0;
        assert!(matches.next().is_none(), "ambiguous operation");
        index
    }

    fn redirect(state: &GameState, destination: TargetRef) -> usize {
        operation(state, |op| op.destination.as_ref() == Some(&destination))
    }

    fn local(state: &GameState, victim: ObjectId) -> usize {
        operation(state, |op| {
            op.destination.is_none() && op.rows.len() == 1 && op.rows[0].recipient == Object(victim)
        })
    }

    fn division(state: &GameState, to: TargetRef, share: impl Fn(&DamageRow) -> u32) -> GameAction {
        division_for(state, P1, to, share)
    }

    fn division_for(
        state: &GameState,
        actor: PlayerId,
        to: TargetRef,
        share: impl Fn(&DamageRow) -> u32,
    ) -> GameAction {
        GameAction::DistributeAmong {
            distribution: rows_for(state, actor, to)
                .iter()
                .map(|row| (row.recipient.clone(), share(row)))
                .collect(),
        }
    }

    // Deliberately use the filtered viewer and the issued IDs. A candidate position
    // identifies a damage occurrence, but an exact choice's sort order is immaterial.
    fn issued(state: &GameState, actor: PlayerId, expected: &GameAction) -> InteractionSubmission {
        let filtered = filter_state_for_viewer(state, actor);
        let view = derive_viewer_interaction(state, &filtered, actor);
        let [slot] = view.opportunities.as_slice() else {
            panic!("one authorized decision")
        };
        let response = match (expected, &slot.response) {
            (
                GameAction::ChooseReplacement { index },
                InteractionOpportunityResponse::ExactChoices { choices },
            ) => {
                let choice = choices.iter().find(|choice| {
                    choice.surfaces.iter().any(|s| matches!(s, Surface::Action { code: InteractionActionCode::ChooseReplacement, .. }))
                        && choice.surfaces.iter().any(|s| matches!(s, Surface::Value { role: InteractionRoleCode::OptionIndex, value, .. } if value == &index.to_string()))
                }).expect("exact operation by original index");
                InteractionResponse::Choose {
                    choice_id: choice.id.clone(),
                }
            }
            (
                GameAction::DistributeAmong { distribution },
                InteractionOpportunityResponse::Schema { candidates, .. },
            ) => {
                let WaitingFor::DistributeAmong {
                    scope: DistributionScope::DamageReplacement { rows, .. },
                    ..
                } = &filtered.waiting_for
                else {
                    panic!("actor must see the damage rows");
                };
                assert_eq!(candidates.len(), distribution.len());
                assert_eq!(rows.len(), distribution.len());
                let mut assignments = Vec::new();
                for ((choice, row), (target, amount)) in
                    candidates.iter().zip(rows).zip(distribution)
                {
                    assert_eq!(target, &row.recipient);
                    assert!(choice.surfaces.iter().any(|s| matches!(s, Surface::Amount { min: 0, max, total: Some(2) } if *max == row.max)));
                    if *amount != 0 {
                        assignments.push(AmountAssignment {
                            choice_id: choice.id.clone(),
                            amount: *amount,
                        });
                    }
                }
                InteractionResponse::AssignAmounts { assignments }
            }
            _ => panic!("wrong interaction for {expected:?}"),
        };
        let reply = InteractionSubmission {
            interaction_id: slot.interaction_id.clone(),
            response,
        };
        assert_eq!(
            &resolve_interaction_response(state, actor, &reply).unwrap(),
            expected
        );
        reply
    }

    fn answer(r: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
        answer_as(r, P1, action)
    }

    fn answer_as(r: &mut GameRunner, actor: PlayerId, action: GameAction) -> Vec<GameEvent> {
        let reply = issued(r.state(), actor, &action);
        let applied = submit_interaction(r.state_mut(), actor, reply).unwrap();
        assert_eq!(applied.action, action);
        assert_eq!(applied.semantic_owner, actor);
        applied.result.events
    }

    fn order(r: &mut GameRunner, index: usize) -> Vec<GameEvent> {
        answer(r, GameAction::ChooseReplacement { index })
    }

    fn allocate(
        r: &mut GameRunner,
        to: TargetRef,
        share: impl Fn(&DamageRow) -> u32,
    ) -> Vec<GameEvent> {
        let action = division(r.state(), to, share);
        answer(r, action)
    }

    // CR 120.4b + CR 614.7a. Positive portions converge once for each recipient.
    // CR 117.3b. No outstanding replacement or continuation may survive resolution.
    fn settled(
        r: &GameRunner,
        events: &[GameEvent],
        source: ObjectId,
        expected: &[(TargetRef, u32)],
    ) {
        let mut hits: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::DamageDealt {
                    source_id,
                    target,
                    amount,
                    is_combat: false,
                    ..
                } if *source_id == source => Some((target.clone(), *amount)),
                _ => None,
            })
            .collect();
        for hit in expected {
            if hit.1 > 0 {
                let pos = hits
                    .iter()
                    .position(|h| h == hit)
                    .unwrap_or_else(|| panic!("missing {hit:?} in {hits:?}"));
                hits.swap_remove(pos);
            }
        }
        assert!(hits.is_empty(), "extra damage: {hits:?}");
        let state = r.state();
        assert!(state.stack.is_empty());
        assert!(state.resolution_stack.is_empty());
        assert!(state.pending_replacement.is_none());
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { player: P0 }),
            "{:?}",
            state.waiting_for
        );
    }

    // CR 608.2f + CR 115.10a + CR 614.9. The target and the other Angel share
    // one budget, exactly as the untargeted Bears do (Harm's Way ruling 5).
    fn spell_splits(name: &str, victim: &str, amount: u32, target: Option<usize>) {
        let mut scenario = board(2);
        let ids = [(); 2].map(|_| card(&mut scenario, P1, victim, Zone::Battlefield));
        let spell = card(&mut scenario, P0, name, Zone::Hand);
        let [way] = shields(&mut scenario);
        let mut r = scenario.build();
        let cast = r.cast(spell);
        match target {
            Some(i) => cast.target_object(ids[i]).commit(),
            None => cast.commit(),
        };
        protect(&mut r, way, Player(P0), spell);
        paused(&mut r, spell, &ids, &[2]);
        original_rows(r.state(), Player(P0), spell, &ids, amount);
        let contract = AiDecisionContract::issue(r.state(), P1);
        for first in 0..=2 {
            let mut branch = reload_redirect(&r);
            let action = division(branch.state(), Player(P0), |row| {
                if row.recipient == Object(ids[0]) {
                    first
                } else {
                    2 - first
                }
            });
            assert!(contract.contains_action(r.state(), &action));
            let events = answer(&mut branch, action);
            let [a, b] = ids;
            let damage = [amount - first, amount - (2 - first)];
            settled(
                &branch,
                &events,
                spell,
                &[
                    (Object(a), damage[0]),
                    (Object(b), damage[1]),
                    (Player(P0), 2),
                ],
            );
            assert_eq!(branch.state().objects[&spell].zone, Zone::Graveyard);
            // CR 120.3a + CR 120.3e + CR 704.5g. Only a zero share leaves lethal damage.
            assert_eq!(branch.life(P0), 18);
            assert!(budgets(branch.state()).is_empty());
            for (id, hit) in ids.into_iter().zip(damage) {
                let creature = &branch.state().objects[&id];
                if hit == amount {
                    assert_eq!(creature.zone, Zone::Graveyard);
                } else {
                    assert_eq!(creature.zone, Zone::Battlefield);
                    assert_eq!(creature.damage_marked(Reader::Outside), hit);
                }
            }
        }
    }

    #[test]
    fn homing_lightning_all_three_splits_in_either_target_order() {
        for target in 0..2 {
            spell_splits("Homing Lightning", "Serra Angel", 4, Some(target));
        }
    }

    #[test]
    fn pyroclasm_all_three_splits() {
        spell_splits("Pyroclasm", "Grizzly Bears", 2, None);
    }

    // CR 602.2b + CR 609.7a. The dealer is the permanent, not its stack entry.
    fn activate(r: &mut GameRunner, source: ObjectId, target: ObjectId) {
        announce_activation(r, source, target);
        assert!(r.state().objects[&source].tapped);
    }

    fn announce_activation(r: &mut GameRunner, source: ObjectId, target: ObjectId) {
        r.act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
        r.act(GameAction::SelectTargets {
            targets: vec![Object(target)],
        })
        .unwrap();
    }

    fn staticaster<const N: usize>() -> (GameRunner, ObjectId, [ObjectId; N]) {
        staticaster_on(board(2))
    }

    fn staticaster_on<const N: usize>(
        mut scenario: GameScenario,
    ) -> (GameRunner, ObjectId, [ObjectId; N]) {
        let source = card(&mut scenario, P0, "Izzet Staticaster", Zone::Battlefield);
        let bears =
            std::array::from_fn(|_| card(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield));
        let [way] = shields(&mut scenario);
        let mut r = scenario.build();
        activate(&mut r, source, bears[0]);
        protect(&mut r, way, Player(P0), source);
        (r, source, bears)
    }

    // CR 614.9 + CR 700.1 + CR 615.10. After redirection Gisela sees one
    // source dealing two to P0, so she rounds prevention only once.
    #[test]
    fn gisela_rounds_converging_staticaster_damage_once() {
        let mut s = board(2);
        let gisela = card(&mut s, P0, "Gisela, Blade of Goldnight", Zone::Battlefield);
        let (mut r, source, bears) = staticaster_on::<2>(s);
        paused(&mut r, source, &bears, &[2]);
        let index = redirect(r.state(), Player(P0));
        let WaitingFor::ReplacementChoice { candidates, .. } = &r.state().waiting_for else {
            unreachable!()
        };
        let rows = &candidates[index].damage.as_ref().unwrap().rows;
        assert_eq!(rows.len(), 2);
        for bear in bears {
            let row = rows
                .iter()
                .find(|row| row.recipient == Object(bear))
                .unwrap();
            assert_eq!(row.source, Some(source));
            assert_eq!((row.incoming, row.max), (1, 1));
            assert_eq!(candidates[local(r.state(), bear)].source_id, gisela);
        }
        let events = order(&mut r, index);
        assert_eq!(r.life(P0), 19);
        settled(&r, &events, source, &[(Player(P0), 1)]);
        let prevented: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::DamagePrevented {
                    source_id,
                    target,
                    amount,
                    ..
                } => Some((*source_id, target.clone(), *amount)),
                _ => None,
            })
            .collect();
        assert_eq!(prevented, [(source, Player(P0), 1)]);
        assert!(budgets(r.state()).is_empty());
        for bear in bears {
            assert_eq!(r.state().objects[&bear].zone, Zone::Battlefield);
            assert_eq!(damage_marked(&r, bear), 0);
        }
    }

    fn operation_rows(state: &GameState, index: usize) -> &[DamageRow] {
        let WaitingFor::ReplacementChoice { candidates, .. } = &state.waiting_for else {
            panic!("expected damage operations")
        };
        &candidates[index].damage.as_ref().unwrap().rows
    }

    fn static_operation(
        state: &GameState,
        actor: PlayerId,
        host: ObjectId,
        victim: ObjectId,
    ) -> usize {
        operation_by_source(state, actor, |id, op| {
            id == host
                && op.destination.is_none()
                && op.rows.iter().any(|row| row.recipient == Object(victim))
        })
    }

    // CR 614.9 + CR 616.1f. Compare origin, current recipient, incoming damage
    // and the offered share independently of the order of the public rows.
    fn portions(rows: &[DamageRow], source: ObjectId, expected: &[(ObjectId, ObjectId, u32, u32)]) {
        let mut actual = Vec::new();
        let mut ids = std::collections::HashSet::new();
        for row in rows {
            assert!(ids.insert(row.occurrence));
            assert_eq!(row.source, Some(source));
            assert!(row.additional_origins.is_empty());
            let (Object(origin), Object(recipient)) = (&row.origin, &row.recipient) else {
                panic!("expected creature damage: {row:?}")
            };
            actual.push((*origin, *recipient, row.incoming, row.max));
        }
        actual.sort_unstable();
        let mut expected = expected.to_vec();
        expected.sort_unstable();
        assert_eq!(actual, expected);
    }

    fn undelivered(r: &GameRunner, events: &[GameEvent], ids: [ObjectId; 2], remaining: &[u32]) {
        assert_eq!(budgets(r.state()), remaining);
        assert_eq!([r.life(P0), r.life(P1)], [20, 20]);
        assert_eq!(ids.map(|id| damage_marked(r, id)), [0, 0]);
        assert!(!events.iter().any(|e| matches!(
            e,
            GameEvent::DamageDealt { .. }
                | GameEvent::DamagePrevented { .. }
                | GameEvent::StackResolved { .. }
        )));
    }

    // CR 120.4b + CR 615.13 + CR 117.3b. Count only actual prevention and
    // require a single completed stack entry across every pause.
    fn prevention_done(
        r: &GameRunner,
        events: &[GameEvent],
        source: ObjectId,
        expected: &[(TargetRef, u32)],
    ) {
        assert_prevention_log(events, source, expected);
        assert!(budgets(r.state()).is_empty());
    }

    fn assert_prevention_log(
        events: &[GameEvent],
        source: ObjectId,
        expected: &[(TargetRef, u32)],
    ) {
        use engine::types::events::StackResolutionOutcome;
        let mut prevented = Vec::new();
        let mut resolutions = Vec::new();
        for event in events {
            match event {
                GameEvent::DamagePrevented {
                    source_id,
                    target,
                    amount,
                    ..
                } => {
                    assert_eq!(*source_id, source);
                    prevented.push((target.clone(), *amount));
                }
                GameEvent::StackResolved { outcome, .. } => resolutions.push(*outcome),
                _ => {}
            }
        }
        prevented.sort_unstable();
        let mut expected = expected.to_vec();
        expected.sort_unstable();
        assert_eq!(prevented, expected);
        assert_eq!(resolutions, [StackResolutionOutcome::Resolved]);
    }

    // CR 614.5 + CR 614.9 + CR 615.10. The doubled residual keeps its
    // history, but both redirected points share Gisela's prevention at P0.
    #[test]
    fn gisela_rounds_once_after_doubling_one_staticaster_hit() {
        let mut s = board(2);
        let gisela = card(&mut s, P0, "Gisela, Blade of Goldnight", Zone::Battlefield);
        let (mut r, source, bears @ [a, b]) = staticaster_on::<2>(s);
        let mut events = paused(&mut r, source, &bears, &[2]);
        let double = static_operation(r.state(), P1, gisela, a);
        portions(operation_rows(r.state(), double), source, &[(a, a, 1, 1)]);
        events.extend(order(&mut r, double));
        r = reload_redirect(&r);
        let way = redirect(r.state(), Player(P0));
        let incoming = [(a, a, 2, 2), (b, b, 1, 1)];
        portions(operation_rows(r.state(), way), source, &incoming);
        events.extend(order(&mut r, way));
        r = reload_redirect(&r);
        portions(rows(r.state(), Player(P0)), source, &incoming);
        undelivered(&r, &events, bears, &[2]);
        events.extend(allocate(&mut r, Player(P0), |_| 1));
        assert_eq!(r.life(P0), 19);
        assert_eq!(bears.map(|id| damage_marked(&r, id)), [1, 0]);
        assert!(bears
            .iter()
            .all(|id| r.state().objects[id].zone == Zone::Battlefield));
        settled(&r, &events, source, &[(Object(a), 1), (Player(P0), 1)]);
        prevention_done(&r, &events, source, &[(Player(P0), 1)]);
    }

    // CR 608.2f + CR 614.9 + CR 615.13. Test of Faith prevents Staticaster's
    // original and redirected points together. CR 615.5 + CR 614.16. Hardened
    // Scales adds one to the single placement of two counters.
    #[test]
    fn test_of_faith_places_counters_once_for_converging_staticaster_damage() {
        let mut s = board(2);
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 2],
        );
        let source = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
        let protected = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let target = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let faith = card(&mut s, P0, "Test of Faith", Zone::Hand);
        card(&mut s, P0, "Hardened Scales", Zone::Battlefield);
        let [way] = shields(&mut s);
        let mut r = s.build();
        passage(&mut r, P0, faith, protected);
        activate(&mut r, source, target);
        protect(&mut r, way, Object(protected), source);

        resolve_and_assert_scaled_faith(&mut r, source, protected);
        assert_eq!(budgets(r.state()), [1]);
        assert_eq!(r.state().objects[&target].zone, Zone::Battlefield);
        assert_eq!(damage_marked(&r, target), 0);
    }

    // CR 615.5 + CR 614.16. Shock supplies both points in one hit, isolating
    // Test of Faith's counter placement from redirection and damage batching.
    #[test]
    fn test_of_faith_places_counters_once_for_a_single_shock() {
        let mut s = board(2);
        s.with_mana_pool(
            P0,
            [ManaType::White, ManaType::White, ManaType::Red]
                .into_iter()
                .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
                .collect(),
        );
        let shock = card(&mut s, P0, "Shock", Zone::Hand);
        let protected = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let faith = card(&mut s, P0, "Test of Faith", Zone::Hand);
        card(&mut s, P0, "Hardened Scales", Zone::Battlefield);
        let mut r = s.build();
        passage(&mut r, P0, faith, protected);
        r.cast(shock).target_object(protected).commit();

        resolve_and_assert_scaled_faith(&mut r, shock, protected);
        assert_eq!(r.state().objects[&shock].zone, Zone::Graveyard);
    }

    fn resolve_and_assert_scaled_faith(r: &mut GameRunner, source: ObjectId, protected: ObjectId) {
        let events = resolve_top(r);
        settled(r, &events, source, &[]);
        assert_eq!(r.state().objects[&protected].zone, Zone::Battlefield);
        assert_eq!(damage_marked(r, protected), 0);
        let mut prevented = Vec::new();
        let mut placements = Vec::new();
        for event in events {
            match event {
                GameEvent::DamagePrevented {
                    source_id,
                    target,
                    amount,
                    ..
                } => prevented.push((source_id, target, amount)),
                GameEvent::CounterAdded {
                    object_id,
                    counter_type,
                    count,
                    actor,
                    ..
                } => placements.push((object_id, counter_type, count, actor)),
                _ => {}
            }
        }
        assert_eq!(prevented, [(source, Object(protected), 2)]);
        assert_eq!(counters(r, protected), 3);
        assert_eq!(placements, [(protected, CounterType::Plus1Plus1, 3, P0)]);
    }

    // CR 608.2f + CR 614.9 + CR 700.1. Both Nomads redirect simultaneous
    // damage to Phytohydra. CR 614.6 + CR 614.16. Scales adds one counter
    // to the single placement replacing both points, in either activation order.
    #[test]
    fn phytohydra_replaces_converging_staticaster_damage_once() {
        let mut s = board(2);
        let source = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
        let [a, b] = [(); 2].map(|()| card(&mut s, P1, "Nomads en-Kor", Zone::Battlefield));
        let hydra = card(&mut s, P1, "Phytohydra", Zone::Battlefield);
        card(&mut s, P1, "Hardened Scales", Zone::Battlefield);
        let mut initial = s.build();
        activate(&mut initial, source, a);
        for order in [[a, b], [b, a]] {
            let mut r = reload_redirect(&initial);
            for nomad in order {
                pass_to_redirect_seat(&mut r, P1);
                announce_activation(&mut r, nomad, hydra);
                resolve_top(&mut r);
                assert_eq!(r.state().stack.len(), 1);
            }
            r = reload_redirect(&r);
            let events = resolve_top(&mut r);
            settled(&r, &events, source, &[]);
            prevention_done(&r, &events, source, &[]);
            let placements: Vec<_> = events
                .into_iter()
                .filter_map(|event| match event {
                    GameEvent::CounterAdded {
                        object_id,
                        counter_type,
                        count,
                        actor,
                        ..
                    } => Some((object_id, counter_type, count, actor)),
                    _ => None,
                })
                .collect();
            assert_eq!(placements, [(hydra, CounterType::Plus1Plus1, 3, P1)]);
            assert_eq!(counters(&r, hydra), 3);
            for id in [a, b, hydra] {
                assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
                assert_eq!(damage_marked(&r, id), 0);
            }
        }
    }

    // CR 609.7a + CR 117.3b. Leave the activation on the stack with P0 holding priority.
    fn reflected_staticaster(
        mut s: GameScenario,
        controllers: [PlayerId; 2],
    ) -> (GameRunner, ObjectId, ObjectId, [ObjectId; 2]) {
        let source = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
        let alchemist = card(&mut s, P0, "Battletide Alchemist", Zone::Battlefield);
        let bears = controllers.map(|seat| card(&mut s, seat, "Grizzly Bears", Zone::Battlefield));
        let reflect = card(&mut s, P1, "Reflect Damage", Zone::Hand);
        let mut r = s.build();
        activate(&mut r, source, bears[0]);
        pass_to_redirect_seat(&mut r, P1);
        r.state_mut()
            .add_mana_to_pool(P1, ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .unwrap();
        let cast = r.cast(reflect).resolve();
        assert!(matches!(cast.final_waiting_for(),
            WaitingFor::DamageSourceChoice { player: P1, options, .. } if options.contains(&source)
        ));
        r.act(GameAction::ChooseDamageSource { source }).unwrap();
        assert_eq!(r.state().objects[&reflect].zone, Zone::Graveyard);
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
        (r, source, alchemist, bears)
    }

    fn assert_alchemist_prompt(r: &GameRunner, alchemist: ObjectId) {
        let WaitingFor::ReplacementChoice {
            player: P0,
            kind: ReplacementChoiceKind::OptionalBranch,
            candidate_count: 2,
            candidates,
            ..
        } = &r.state().waiting_for
        else {
            panic!(
                "expected P0's Alchemist choice, got {:?}",
                r.state().waiting_for
            );
        };
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].source_id, alchemist);
        assert_ne!(candidates[0].description, "Decline");
        assert_eq!(candidates[1].description, "Decline");
    }

    // CR 616.1f + CR 120.3a. Either answer finishes the event immediately.
    fn assert_alchemist_answers(
        r: &GameRunner,
        events: &[GameEvent],
        source: ObjectId,
        alchemist: ObjectId,
        creatures: [ObjectId; 2],
        redirect_to: Option<PlayerId>,
    ) {
        assert_alchemist_prompt(r, alchemist);
        for (index, damage, life, prevented) in
            [(0, 1, 19, Some((Player(P0), 1))), (1, 2, 18, None)]
        {
            let mut branch = reload_redirect(r);
            assert_eq!(branch.state().waiting_for, r.state().waiting_for);
            let mut log = events.to_vec();
            log.extend(answer_as(
                &mut branch,
                P0,
                GameAction::ChooseReplacement { index },
            ));
            let recipient = redirect_to.unwrap_or(P0);
            settled(&branch, &log, source, &[(Player(recipient), damage)]);
            assert_prevention_log(&log, source, prevented.as_slice());
            assert_eq!(branch.life(recipient), life);
            assert_eq!(branch.life(if recipient == P0 { P1 } else { P0 }), 20);
            for creature in creatures {
                assert_eq!(branch.state().objects[&creature].zone, Zone::Battlefield);
                assert_eq!(damage_marked(&branch, creature), 0);
            }
            if let (Some(to), Some(_)) = (redirect_to, prevented) {
                assert_redirect_remaining(branch.state(), Player(to), source, 1);
            } else {
                assert!(budgets(branch.state()).is_empty());
            }
        }
    }

    // CR 614.9 + CR 700.1 + CR 615.10. Reflect Damage sends both points
    // to P0 at once, so the lone Cleric can prevent one point just once.
    #[test]
    fn battletide_alchemist_offers_one_choice_for_reflected_staticaster_damage() {
        for (controllers, modifier) in [
            ([P1, P1], None),
            ([P0, P1], None),
            ([P1, P0], None),
            // CR 616.2. Even after reflection, two points fall below Divine Presence's four.
            ([P1, P1], Some("Divine Presence")),
        ] {
            let mut s = board(2);
            if let Some(name) = modifier {
                card(&mut s, P0, name, Zone::Battlefield);
            }
            let (mut r, source, alchemist, bears) = reflected_staticaster(s, controllers);
            let events = resolve_top(&mut r);
            undelivered(&r, &events, bears, &[]);
            bind(&mut r);
            assert_alchemist_answers(&r, &events, source, alchemist, bears, None);
        }
    }

    #[test]
    fn battletide_alchemist_offers_one_choice_after_separate_jade_monolith_redirects() {
        assert_distinct_staticaster_redirects("Grizzly Bears", Some("Jade Monolith"));
    }

    #[test]
    fn battletide_alchemist_offers_one_choice_after_two_zhalfirin_crusader_redirects() {
        assert_distinct_staticaster_redirects("Zhalfirin Crusader", None);
    }

    // CR 608.2f + CR 614.9. Separate activations redirect one point each,
    // but Staticaster still deals both points to P0 simultaneously.
    // CR 700.1 + CR 615.10. One Cleric gives P0 one choice to prevent one.
    fn assert_distinct_staticaster_redirects(name: &str, artifact: Option<&str>) {
        let mut s = board(2);
        let source = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
        let alchemist = card(&mut s, P0, "Battletide Alchemist", Zone::Battlefield);
        let creatures = [(); 2].map(|_| card(&mut s, P1, name, Zone::Battlefield));
        let jade = artifact.map(|name| card(&mut s, P0, name, Zone::Battlefield));
        let mut r = s.build();

        for creature in creatures {
            if let Some(jade) = jade {
                let activation = r.activate(jade, 0).target_object(creature).resolve();
                choose_source(&mut r, activation.final_waiting_for(), source);
            } else {
                // CR 117.3b/d + CR 106.4. Pass to P1 for each activation.
                // The four white mana from board() cover both {1}{W} costs.
                pass_to_redirect_seat(&mut r, P1);
                r.activate(creature, 0).target_player(P0).resolve();
            }
            assert_eq!(r.state().waiting_for, WaitingFor::Priority { player: P0 });
        }

        activate(&mut r, source, creatures[0]);
        let events = resolve_top(&mut r);
        undelivered(&r, &events, creatures, &[]);
        bind(&mut r);
        assert_alchemist_answers(&r, &events, source, alchemist, creatures, None);
    }

    // CR 615.10 + CR 700.1. Remember the choice on reflected damage, then
    // replay it once when two separate Jade redirects converge after reload.
    #[test]
    fn battletide_alchemist_replays_accept_and_decline_once_for_distinct_redirects() {
        use engine::types::actions::ReplacementAutoChoice;

        let mut s = board(2);
        let jade = card(&mut s, P0, "Jade Monolith", Zone::Battlefield);
        let second = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
        let (mut r, first, alchemist, bears) = reflected_staticaster(s, [P1; 2]);
        let events = resolve_top(&mut r);
        assert_alchemist_prompt(&r, alchemist);
        for (index, damage, life, prevented) in
            [(0, 1, 18, Some((Player(P0), 1))), (1, 2, 16, None)]
        {
            let mut branch = reload_redirect(&r);
            let mut log = events.clone();
            let choice = ReplacementAutoChoice::Optional { index };
            log.extend(
                branch
                    .act(GameAction::ChooseReplacementAndRemember { choice })
                    .unwrap()
                    .events,
            );
            settled(&branch, &log, first, &[(Player(P0), damage)]);
            prevention_done(&branch, &log, first, prevented.as_slice());

            branch = reload_redirect(&branch);
            for bear in bears {
                let activation = branch.activate(jade, 0).target_object(bear).resolve();
                choose_source(&mut branch, activation.final_waiting_for(), second);
            }
            activate(&mut branch, second, bears[0]);
            let replay = resolve_top(&mut branch);
            settled(&branch, &replay, second, &[(Player(P0), damage)]);
            prevention_done(&branch, &replay, second, prevented.as_slice());
            assert_eq!(branch.life(P0), life);
        }
    }

    // CR 616.1 + CR 615.10 + CR 614.9. P0 can prevent one of the two
    // reflected points before Harm's Way redirects the remainder to P1.
    #[test]
    fn alchemist_precedes_harms_way_once_for_both_reflected_hits() {
        let mut s = board(2);
        let way = card(&mut s, P0, "Harm's Way", Zone::Hand);
        let (mut r, source, alchemist, bears) = reflected_staticaster(s, [P1; 2]);
        add_white_mana(&mut r);
        protect_as(&mut r, P0, way, Player(P1), source);
        let mut events = paused(&mut r, source, &bears, &[2]);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ReplacementChoice {
                candidate_count: 2,
                ..
            }
        ));
        let prevent = operation_by_source(r.state(), P0, |id, _| id == alchemist);
        let redirect = operation_for(r.state(), P0, |op| op.destination == Some(Player(P1)));
        for index in [prevent, redirect] {
            let rows = operation_rows(r.state(), index);
            assert_eq!(rows.len(), 2);
            assert_ne!(rows[0].occurrence, rows[1].occurrence);
            for bear in bears {
                let row = rows.iter().find(|row| row.origin == Object(bear)).unwrap();
                assert_eq!(row.source, Some(source));
                assert_eq!(row.recipient, Player(P0));
                assert_eq!(row.incoming, 1);
            }
        }
        events.extend(answer_as(
            &mut r,
            P0,
            GameAction::ChooseReplacement { index: prevent },
        ));
        undelivered(&r, &events, bears, &[2]);
        assert_alchemist_answers(&r, &events, source, alchemist, bears, Some(P1));
    }

    // CR 700.1 + CR 616.1f + CR 615.5 + CR 614.16: after the redirect,
    // Vigor prevents one hit on B. Scales modifies one placement of three.
    #[test]
    fn vigor_places_counters_once_for_converging_staticaster_damage() {
        let mut s = board(2);
        let source = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
        let ids = [(); 3].map(|_| card(&mut s, P1, "Grizzly Bears", Zone::Battlefield));
        let [a, b, c] = ids;
        card(&mut s, P1, "Vigor", Zone::Battlefield);
        card(&mut s, P1, "Hardened Scales", Zone::Battlefield);
        let [way] = shields(&mut s);
        let mut r = s.build();
        activate(&mut r, source, a);
        protect(&mut r, way, Object(b), source);
        let mut events = paused(&mut r, source, &ids, &[2]);
        let index = redirect(r.state(), Object(b));
        events.extend(order(&mut r, index));
        r = reload_redirect(&r);
        original_rows(r.state(), Object(b), source, &ids, 1);
        events.extend(allocate(&mut r, Object(b), |row| {
            u32::from(row.recipient == Object(a) || row.recipient == Object(c))
        }));
        settled(&r, &events, source, &[]);
        prevention_done(&r, &events, source, &[(Object(b), 3)]);
        assert_eq!(counters(&r, b), 4);
        let placements: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::CounterAdded {
                    object_id,
                    counter_type: CounterType::Plus1Plus1,
                    count,
                    ..
                } => Some((*object_id, *count)),
                _ => None,
            })
            .collect();
        assert_eq!(placements, [(b, 4)]);
    }

    // CR 608.2f + CR 614.9 + CR 616.1f. P1 redirects A's and C's points
    // before Torbran applies. Under CR 700.1 + CR 614.5, Staticaster now deals
    // three to B in one event, so Torbran adds two only once.
    #[test]
    fn torbran_adds_once_to_original_and_redirected_staticaster_damage() {
        let mut s = board(2);
        let source = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
        let torbran = card(&mut s, P0, "Torbran, Thane of Red Fell", Zone::Battlefield);
        let ids = [(); 3].map(|_| card(&mut s, P1, "Colossal Dreadmaw", Zone::Battlefield));
        let [a, b, c] = ids;
        let [way] = shields(&mut s);
        let mut r = s.build();
        activate(&mut r, source, a);
        protect(&mut r, way, Object(b), source);

        let mut events = paused(&mut r, source, &ids, &[2]);
        for id in ids {
            static_operation(r.state(), P1, torbran, id);
        }
        let index = redirect(r.state(), Object(b));
        events.extend(order(&mut r, index));
        r = reload_redirect(&r);
        original_rows(r.state(), Object(b), source, &ids, 1);
        assert_eq!(budgets(r.state()), [2]);
        events.extend(allocate(&mut r, Object(b), |row| {
            u32::from(row.recipient == Object(a) || row.recipient == Object(c))
        }));

        // CR 120.3e + CR 704.5g. Five damage leaves the 6/6 alive.
        settled(&r, &events, source, &[(Object(b), 5)]);
        prevention_done(&r, &events, source, &[]);
        assert_eq!([r.life(P0), r.life(P1)], [20, 20]);
        assert_eq!(ids.map(|id| damage_marked(&r, id)), [0, 5, 0]);
        for id in ids {
            assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
        }
    }

    // CR 614.9 + CR 616.1f + CR 616.2. Only P1 can redirect, but P2's
    // original point and both redirected points form one Staticaster hit
    // for Torbran (CR 700.1 + CR 614.5).
    #[test]
    fn torbran_adds_once_when_harms_way_redirects_to_another_opponents_dreadmaw() {
        let mut s = board(3);
        let source = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
        let torbran = card(&mut s, P0, "Torbran, Thane of Red Fell", Zone::Battlefield);
        let ids =
            [P1, P1, P2].map(|seat| card(&mut s, seat, "Colossal Dreadmaw", Zone::Battlefield));
        let [a, b, destination] = ids;
        let [way] = shields(&mut s);
        let mut r = s.build();
        activate(&mut r, source, a);
        protect(&mut r, way, Object(destination), source);

        let mut events = paused(&mut r, source, &ids, &[2]);
        for id in [a, b] {
            static_operation(r.state(), P1, torbran, id);
        }
        let index = redirect(r.state(), Object(destination));
        portions(
            operation_rows(r.state(), index),
            source,
            &[(a, a, 1, 1), (b, b, 1, 1)],
        );
        events.extend(order(&mut r, index));

        settled(&r, &events, source, &[(Object(destination), 5)]);
        prevention_done(&r, &events, source, &[]);
        assert_eq!([P0, P1, P2].map(|seat| r.life(seat)), [20; 3]);
        for id in ids {
            assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
        }
        assert_eq!(ids.map(|id| damage_marked(&r, id)), [0, 0, 5]);
    }

    // CR 614.3 + CR 614.4 + CR 614.9. No allocation when the whole wave fits.
    #[test]
    fn forced_allocations_spend_only_the_positive_damage() {
        let (mut r, source, [bear]) = staticaster();
        let events = resolve_top(&mut r);
        settled(&r, &events, source, &[(Player(P0), 1)]);
        assert_eq!(r.life(P0), 19);
        assert_eq!(damage_marked(&r, bear), 0);
        assert_eq!(budgets(r.state()), [1]);

        let (mut r, source, bears) = staticaster::<2>();
        let events = resolve_top(&mut r);
        settled(&r, &events, source, &[(Player(P0), 2)]);
        assert_eq!(r.life(P0), 18);
        assert!(budgets(r.state()).is_empty());
        for id in bears {
            assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
            assert_eq!(damage_marked(&r, id), 0);
        }
    }

    // CR 614.3 + CR 614.4. Earlier damage stays marked. Each later activation
    // uses only one point of the same shield, including after a save.
    #[test]
    fn successive_activations_only_redirect_future_damage() {
        let mut s = board(2);
        let source = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
        let angel = card(&mut s, P1, "Serra Angel", Zone::Battlefield);
        let untaps = [(); 2].map(|_| card(&mut s, P0, "Act of Treason", Zone::Hand));
        let [way] = shields(&mut s);
        s.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 2],
        );
        let mut r = s.build();
        activate(&mut r, source, angel);
        let events = resolve_top(&mut r);
        settled(&r, &events, source, &[(Object(angel), 1)]);
        protect(&mut r, way, Player(P0), source);
        assert_eq!(budgets(r.state()), [2]);
        for (untap, life) in untaps.into_iter().zip([19, 18]) {
            r = reload_redirect(&r);
            r.cast(untap).target_object(source).resolve();
            assert!(!r.state().objects[&source].tapped);
            activate(&mut r, source, angel);
            let events = resolve_top(&mut r);
            settled(&r, &events, source, &[(Player(P0), 1)]);
            assert_eq!(damage_marked(&r, angel), 1);
            assert_eq!(r.life(P0), life);
        }
        assert!(budgets(r.state()).is_empty());
    }

    fn snapshot(state: &GameState) -> serde_json::Value {
        serde_json::to_value(PersistedGameState::capture(state.clone())).unwrap()
    }

    fn reject(r: &mut GameRunner, actor: PlayerId, reply: InteractionSubmission) {
        let before = snapshot(r.state());
        assert!(submit_interaction(r.state_mut(), actor, reply).is_err());
        assert_eq!(snapshot(r.state()), before);
    }

    fn private_prompt(state: &GameState, other: PlayerId) {
        let opponent = filter_state_for_viewer(state, other);
        assert!(derive_viewer_interaction(state, &opponent, other)
            .opportunities
            .is_empty());
        for view in [opponent, filter_state_for_unseated_viewer(state)] {
            assert!(view.resolution_stack.is_empty());
            assert!(view.pending_combat_lifelink.is_none());
            assert!(view.pending_damage_replacements.is_empty());
            match view.waiting_for {
                WaitingFor::DistributeAmong {
                    scope: DistributionScope::DamageReplacement { rows, .. },
                    ..
                } => assert!(rows.is_empty()),
                WaitingFor::ReplacementChoice { candidates, .. } => {
                    assert!(candidates.iter().all(|c| c.damage.is_none()))
                }
                _ => {}
            }
        }
    }

    // CR 614.9. Every one-point row is independently bounded, including rows
    // with identical names. Reject malformed replay vectors and opaque IDs.
    #[test]
    fn three_one_point_hits_offer_any_two_and_reject_invalid_assignments_atomically() {
        let (mut r, source, bears) = staticaster::<3>();
        paused(&mut r, source, &bears, &[2]);
        original_rows(r.state(), Player(P0), source, &bears, 1);
        private_prompt(r.state(), P0);
        let action = division(r.state(), Player(P0), |row| {
            u32::from(row.recipient != Object(bears[2]))
        });
        let GameAction::DistributeAmong { distribution } = &action else {
            unreachable!()
        };
        let [a, b, c] = std::array::from_fn(|i| distribution[i].0.clone());
        for distribution in [
            vec![],
            vec![(a.clone(), 1), (b.clone(), 1)],
            vec![
                (a.clone(), 1),
                (b.clone(), 1),
                (c.clone(), 0),
                (a.clone(), 0),
            ],
            vec![(b.clone(), 1), (a.clone(), 1), (c.clone(), 0)],
            vec![(a.clone(), 1), (a.clone(), 1), (c.clone(), 0)],
            vec![(a.clone(), 1), (Object(source), 1), (c.clone(), 0)],
            vec![(a.clone(), 2), (b.clone(), 0), (c.clone(), 0)],
            vec![(a.clone(), 0), (b.clone(), 1), (c.clone(), 0)],
            vec![(a.clone(), 1), (b.clone(), 1), (c.clone(), 1)],
            vec![(a, u32::MAX), (b, 2), (c, 1)],
        ] {
            let before = snapshot(r.state());
            assert!(apply(
                r.state_mut(),
                P1,
                GameAction::DistributeAmong { distribution }
            )
            .is_err());
            assert_eq!(snapshot(r.state()), before);
        }
        let reply = issued(r.state(), P1, &action);
        reject(&mut r, P0, reply.clone());
        let InteractionResponse::AssignAmounts { assignments } = &reply.response else {
            unreachable!()
        };
        let first = assignments[0].clone();
        for assignments in [
            vec![],
            vec![first.clone()],
            vec![first.clone(), first.clone()],
            vec![AmountAssignment {
                amount: 2,
                ..first.clone()
            }],
            vec![
                AmountAssignment {
                    amount: u32::MAX,
                    ..first.clone()
                },
                assignments[1].clone(),
            ],
            vec![
                AmountAssignment {
                    amount: 0,
                    ..first.clone()
                },
                assignments[1].clone(),
            ],
            vec![
                AmountAssignment {
                    choice_id: InteractionChoiceId("unknown".into()),
                    amount: 1,
                },
                assignments[1].clone(),
            ],
        ] {
            reject(
                &mut r,
                P1,
                InteractionSubmission {
                    interaction_id: reply.interaction_id.clone(),
                    response: InteractionResponse::AssignAmounts { assignments },
                },
            );
        }

        let ai = AiDecisionContract::issue(r.state(), P1);
        for unprotected in bears {
            let mut branch = reload_redirect(&r);
            let action = division(branch.state(), Player(P0), |row| {
                u32::from(row.recipient != Object(unprotected))
            });
            assert!(ai.contains_action(r.state(), &action));
            let events = answer(&mut branch, action);
            settled(
                &branch,
                &events,
                source,
                &[(Player(P0), 2), (Object(unprotected), 1)],
            );
            assert_eq!(branch.life(P0), 18);
            for id in bears {
                assert_eq!(branch.state().objects[&id].zone, Zone::Battlefield);
                assert_eq!(damage_marked(&branch, id), u32::from(id == unprotected));
            }
        }
    }

    #[test]
    fn exact_confirmation_respects_row_caps_and_checked_totals() {
        for (amounts, exact) in [
            ([(1, 1), (1, 0)], false),
            ([(1, 1), (1, 1)], true),
            ([(1, 2), (1, 0)], false),
            ([(u32::MAX, u32::MAX), (3, 3)], false),
        ] {
            let controls = project_amount_assignment_controls(&amounts, 0, Some(2));
            assert_eq!(controls.exact_confirmable, exact);
        }
        assert!(project_amount_assignment_controls(&[(1, 1), (1, 0)], 0, Some(2)).confirmable);
    }

    // CR 723.5. P1's turn is controlled by P2. P1 still controls the shield.
    #[test]
    fn controlled_turn_submits_the_protected_seats_occurrence_choice() {
        let mut s = board(3);
        s.at_phase(Phase::End)
            .with_library_top(P1, &["Grizzly Bears"]);
        let source = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
        let bears = [(); 3].map(|_| card(&mut s, P1, "Grizzly Bears", Zone::Battlefield));
        let [way] = shields(&mut s);
        s.add_basic_land(P1, engine::types::mana::ManaColor::White);
        let mut r = s.build();
        r.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(r.state().active_player, P1);
        pass_to_redirect_seat(&mut r, P0);
        activate(&mut r, source, bears[0]);
        protect(&mut r, way, Player(P0), source);
        r.state_mut().turn_decision_controller = Some(P2);
        // The controller now holds P1's priority. Resync the existing window
        // before passing, as in turn_control_empty_stack_priority_advances_phase.
        engine::game::public_state::sync_waiting_for(
            r.state_mut(),
            &WaitingFor::Priority { player: P1 },
        );
        assert_eq!(
            engine::game::turn_control::authorized_submitter(r.state()),
            Some(P2)
        );
        resolve_top(&mut r);
        bind(&mut r);
        let actor = engine::game::turn_control::authorized_submitter(r.state()).unwrap();
        assert_eq!(actor, P2);
        let action = division(r.state(), Player(P0), |row| {
            u32::from(row.recipient != Object(bears[0]))
        });
        let reply = issued(r.state(), actor, &action);
        reject(&mut r, P1, reply.clone());
        let result = submit_interaction(r.state_mut(), actor, reply).unwrap();
        assert_eq!(result.semantic_owner, P1);
        assert_eq!(r.life(P0), 18);
        assert_eq!(bears.map(|id| damage_marked(&r, id)), [1, 0, 0]);
        assert!(r.state().stack.is_empty() && r.state().resolution_stack.is_empty());
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
    }

    fn replay_step(r: &mut GameRunner, seq: u32, action: GameAction) -> Vec<GameEvent> {
        use engine::types::replay::{RecordedAction, RecordedActionKind};
        let recorded = RecordedAction {
            seq,
            actor: P1,
            action,
            kind: RecordedActionKind::Submitted,
            pile_disclosures: Vec::new(),
        };
        let wire = serde_json::to_vec(&recorded).unwrap();
        let step: RecordedAction = serde_json::from_slice(&wire).unwrap();
        apply(r.state_mut(), step.actor, step.action)
            .unwrap()
            .events
    }

    // Identical materialized actions can mean different things at neighboring
    // prompts. Only the issued ID authorizes a live submission. Replay consumes
    // the recorded actions through the same apply path as ReplayPlayer.
    fn repeat_at_next_prompt(
        r: &mut GameRunner,
        action: GameAction,
        reload: bool,
    ) -> Vec<GameEvent> {
        let mut ai = reload_redirect(r);
        let mut replay = reload_redirect(r);
        let old = issued(r.state(), P1, &action);
        let original = AiDecisionContract::issue(ai.state(), P1);
        let mut events = Vec::new();
        let mut ai_hits = Vec::new();
        let mut replay_hits = Vec::new();
        for step in 0..2 {
            let reply = issued(r.state(), P1, &action);
            if step == 1 {
                assert_ne!(old.interaction_id, reply.interaction_id);
                reject(r, P1, old.clone());
                reject(
                    r,
                    P1,
                    InteractionSubmission {
                        interaction_id: reply.interaction_id.clone(),
                        response: old.response.clone(),
                    },
                );
                let before = snapshot(r.state());
                assert!(apply_with_rejection(r.state_mut(), P1, action.clone()).is_err());
                assert_eq!(snapshot(r.state()), before);
                let before = snapshot(ai.state());
                assert!(matches!(
                    apply_ai_action_proposal(ai.state_mut(), &original, P1, action.clone(), 0),
                    AiProposalApplication::Stale
                ));
                assert_eq!(snapshot(ai.state()), before);
            }
            let applied = submit_interaction(r.state_mut(), P1, reply).unwrap();
            assert_eq!(applied.action, action);
            events.extend(applied.result.events);

            let current = AiDecisionContract::issue(ai.state(), P1);
            let AiProposalApplication::AppliedAction { result } =
                apply_ai_action_proposal(ai.state_mut(), &current, P1, action.clone(), 0)
            else {
                panic!("fresh AI decision must apply: {action:?}");
            };
            ai_hits.extend(result.events);
            replay_hits.extend(replay_step(&mut replay, step, applied.action));
            if step == 0 && reload {
                *r = reload_redirect(r);
            }
            for branch in [&ai, &replay] {
                assert_eq!(branch.state().waiting_for, r.state().waiting_for);
                assert_eq!(budgets(branch.state()), budgets(r.state()));
            }
        }
        // Two order picks still owe the allocation. Finish all three branches
        // to compare the resulting hits, while leaving the caller at the split.
        let mut reference = reload_redirect(r);
        let mut expected = events.clone();
        if matches!(action, GameAction::ChooseReplacement { .. }) {
            let split = division(reference.state(), Player(P0), |_| 1);
            expected.extend(answer(&mut reference, split.clone()));
            let current = AiDecisionContract::issue(ai.state(), P1);
            let AiProposalApplication::AppliedAction { result } =
                apply_ai_action_proposal(ai.state_mut(), &current, P1, split.clone(), 0)
            else {
                panic!("AI split after ordering");
            };
            ai_hits.extend(result.events);
            replay_hits.extend(replay_step(&mut replay, 2, split));
        }
        let hits = |events: &[GameEvent]| {
            events
                .iter()
                .filter_map(|e| match e {
                    GameEvent::DamageDealt {
                        source_id,
                        target,
                        amount,
                        ..
                    } => Some((*source_id, target.clone(), *amount)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(!hits(&expected).is_empty());
        assert_eq!(hits(&ai_hits), hits(&expected));
        assert_eq!(hits(&replay_hits), hits(&expected));
        events
    }

    fn two_shields(
        mut s: GameScenario,
        a: ObjectId,
        destination: TargetRef,
    ) -> (GameRunner, ObjectId) {
        let lightning = card(&mut s, P0, "Homing Lightning", Zone::Hand);
        let [first, second] = shields(&mut s);
        let mut r = s.build();
        r.cast(lightning).target_object(a).commit();
        protect(&mut r, first, destination, lightning);
        protect(&mut r, second, Player(P0), lightning);
        (r, lightning)
    }

    // CR 614.5 + CR 616.1. Choosing either shield first must spend exactly
    // that shield, even when both assignments are the same dense [1,1].
    #[test]
    fn two_independent_shields_rotate_the_same_seats_allocation() {
        let mut s = board(3);
        let ids = angels(&mut s);
        let [a, b] = ids;
        let (mut r, lightning) = two_shields(s, a, Player(P2));
        paused(&mut r, lightning, &ids, &[2, 2]);
        private_prompt(r.state(), P0);
        for (first, second) in [(P0, P2), (P2, P0)] {
            let mut branch = reload_redirect(&r);
            let index = redirect(branch.state(), Player(first));
            order(&mut branch, index);
            assert_eq!(budgets(branch.state()), [2, 2]);
            let branch = reload_redirect(&branch);
            original_rows(branch.state(), Player(first), lightning, &ids, 4);
            let split = division(branch.state(), Player(first), |_| 1);
            let mut intermediate = reload_redirect(&branch);
            answer(&mut intermediate, split.clone());
            original_rows(intermediate.state(), Player(second), lightning, &ids, 3);
            assert_eq!(budgets(intermediate.state()), [2]);
            assert_eq!([intermediate.life(P0), intermediate.life(P2)], [20, 20]);
            assert_eq!(ids.map(|id| damage_marked(&intermediate, id)), [0, 0]);

            for reload in [false, true] {
                let mut live = reload_redirect(&branch);
                let events = repeat_at_next_prompt(&mut live, split.clone(), reload);
                settled(
                    &live,
                    &events,
                    lightning,
                    &[
                        (Object(a), 2),
                        (Object(b), 2),
                        (Player(P0), 2),
                        (Player(P2), 2),
                    ],
                );
                assert_eq!(ids.map(|id| damage_marked(&live, id)), [2, 2]);
                assert_eq!([live.life(P0), live.life(P2)], [18, 18]);
                assert!(budgets(live.state()).is_empty());
            }
        }
    }

    // CR 616.1 + CR 616.2 + CR 614.9. P0 redirects one point from each Bear.
    // P1 can then redirect from the combined hit and the remaining original hit.
    #[test]
    fn second_shield_keeps_both_origins_of_one_redirected_row_after_reload() {
        let mut s = board(2);
        let bears = [P0, P0, P1].map(|seat| card(&mut s, seat, "Grizzly Bears", Zone::Battlefield));
        let spell = card(&mut s, P0, "Pyroclasm", Zone::Hand);
        let first = card(&mut s, P0, "Harm's Way", Zone::Hand);
        let [second] = shields(&mut s);
        s.add_basic_land(P0, engine::types::mana::ManaColor::White);
        let mut r = s.build();
        r.cast(spell).commit();
        protect(&mut r, second, Player(P0), spell);
        protect_as(&mut r, P0, first, Player(P1), spell);
        paused(&mut r, spell, &bears, &[2, 2]);
        let initial = rows_for(r.state(), P0, Player(P1));
        assert_eq!(initial.len(), 2);
        for row in initial {
            assert_eq!(row.source, Some(spell));
            assert_eq!(row.incoming, 2);
            assert_eq!(row.origin, row.recipient);
            assert!(row.additional_origins.is_empty());
        }
        let origins = [initial[0].origin.clone(), initial[1].origin.clone()];
        for bear in &bears[..2] {
            assert!(origins.contains(&Object(*bear)));
        }
        let split = division_for(r.state(), P0, Player(P1), |_| 1);
        let mut events = answer_as(&mut r, P0, split);
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::DamageDealt { .. })));
        let prompt = r.state().waiting_for.clone();
        r = reload_redirect(&r);
        assert_eq!(r.state().waiting_for, prompt);
        assert_eq!(budgets(r.state()), [2]);
        let viewer = filter_state_for_viewer(r.state(), P1);
        let offered = rows(&viewer, Player(P0));
        assert_eq!(offered, rows(r.state(), Player(P0)));
        assert_eq!(offered.len(), 2);
        let combined = offered
            .iter()
            .find(|row| row.recipient == Player(P1))
            .unwrap();
        assert_eq!(combined.source, Some(spell));
        assert_eq!((combined.incoming, combined.max), (2, 2));
        assert_eq!(combined.origin, origins[0]);
        assert_eq!(combined.additional_origins, origins[1..]);
        let own = offered
            .iter()
            .find(|row| row.recipient == Object(bears[2]))
            .unwrap();
        assert_eq!(own.incoming, 2);
        assert!(own.additional_origins.is_empty());
        let action = division(r.state(), Player(P0), |_| 1);
        let mut duplicate = issued(r.state(), P1, &action);
        let InteractionResponse::AssignAmounts { assignments } = &mut duplicate.response else {
            unreachable!()
        };
        assignments[1] = assignments[0].clone();
        reject(&mut r, P1, duplicate);
        events.extend(answer(&mut r, action));
        let [a, b, c] = bears;
        settled(
            &r,
            &events,
            spell,
            &[
                (Object(a), 1),
                (Object(b), 1),
                (Object(c), 1),
                (Player(P0), 2),
                (Player(P1), 1),
            ],
        );
        assert_eq!(bears.map(|id| damage_marked(&r, id)), [1, 1, 1]);
        assert_eq!([r.life(P0), r.life(P1)], [18, 19]);
        assert!(budgets(r.state()).is_empty());
    }

    fn conjurants() -> (GameRunner, ObjectId, [ObjectId; 2]) {
        let mut s = board(2);
        let ids = [(); 2].map(|_| {
            let id = card(&mut s, P1, "Ugin's Conjurant", Zone::Battlefield);
            s.with_counter(id, CounterType::Plus1Plus1, 6);
            id
        });
        let giant = card(&mut s, P0, "Bonecrusher Giant", Zone::Hand);
        let pyro = card(&mut s, P0, "Pyroclasm", Zone::Hand);
        let [way] = shields(&mut s);
        let mut r = s.build();
        let stomp = r
            .cast(giant)
            .adventure_face(false)
            .target_player(P1)
            .resolve();
        stomp.assert_life_delta(P1, -2);
        assert_eq!(stomp.zone_of(giant), Zone::Exile);
        r.cast(pyro).commit();
        protect(&mut r, way, Player(P0), pyro);
        paused(&mut r, pyro, &ids, &[2]);
        (r, pyro, ids)
    }

    fn counters(r: &GameRunner, id: ObjectId) -> u32 {
        r.state().objects[&id].counters(Reader::Outside)[&CounterType::Plus1Plus1]
    }

    // CR 615.12 + CR 615.12a + CR 616.1f. A removal selected before the
    // redirect sees two. A removal selected after the split sees only one.
    fn finish_conjurants(
        r: &mut GameRunner,
        pyro: ObjectId,
        ids: [ObjectId; 2],
        removed: [u32; 2],
    ) {
        *r = reload_redirect(r);
        original_rows(r.state(), Player(P0), pyro, &ids, 2);
        assert_eq!(budgets(r.state()), [2]);
        assert_eq!(ids.map(|id| counters(r, id)), [6, 6]);
        assert_eq!(ids.map(|id| damage_marked(r, id)), [0, 0]);
        let events = allocate(r, Player(P0), |_| 1);
        settled(
            r,
            &events,
            pyro,
            &[(Object(ids[0]), 1), (Object(ids[1]), 1), (Player(P0), 2)],
        );
        assert_eq!([r.life(P0), r.life(P1)], [18, 18]);
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::DamagePrevented { .. })));
        for (id, amount) in ids.into_iter().zip(removed) {
            assert_eq!(damage_marked(r, id), 1);
            assert_eq!(counters(r, id), 6 - amount);
            let removals: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    GameEvent::CounterRemoved {
                        object_id,
                        counter_type: CounterType::Plus1Plus1,
                        count,
                        ..
                    } if *object_id == id => Some(*count),
                    _ => None,
                })
                .collect();
            assert_eq!(removals, [amount]);
        }
    }

    #[test]
    fn unpreventable_removals_survive_joint_order_and_allocation_reload() {
        let (r, pyro, ids) = conjurants();
        for prior in [None, Some(ids[0]), Some(ids[1])] {
            let mut live = reload_redirect(&r);
            if let Some(id) = prior {
                let index = local(live.state(), id);
                order(&mut live, index);
                assert_eq!(ids.map(|id| counters(&live, id)), [6, 6]);
                live = reload_redirect(&live);
            }
            let index = redirect(live.state(), Player(P0));
            order(&mut live, index);
            finish_conjurants(
                &mut live,
                pyro,
                ids,
                ids.map(|id| if Some(id) == prior { 2 } else { 1 }),
            );
        }
    }

    #[test]
    fn same_index_cannot_reuse_the_previous_removal_prompt() {
        let (r, pyro, ids) = conjurants();
        let (index, selected) = ids
            .map(|id| (local(r.state(), id), id))
            .into_iter()
            .min()
            .unwrap();
        assert!(index < 2);
        // Either the other removal or the cap can occupy the repeated index.
        let mut probe = reload_redirect(&r);
        order(&mut probe, index);
        let removed = if redirect(probe.state(), Player(P0)) == index {
            ids.map(|id| if id == selected { 2 } else { 1 })
        } else {
            [2, 2]
        };
        for reload in [false, true] {
            let mut live = reload_redirect(&r);
            let events =
                repeat_at_next_prompt(&mut live, GameAction::ChooseReplacement { index }, reload);
            assert!(!events.iter().any(|e| matches!(
                e,
                GameEvent::CounterRemoved { .. } | GameEvent::DamageDealt { .. }
            )));
            finish_conjurants(&mut live, pyro, ids, removed);
        }
    }

    fn daughter_of_autumn(s: &mut GameScenario, player: PlayerId) -> ObjectId {
        s.add_creature_from_oracle(
            player,
            "Daughter of Autumn",
            2,
            4,
            "{W}: The next 1 damage that would be dealt to target white creature this turn is dealt to Daughter of Autumn instead.",
        )
        .id()
    }

    #[test]
    fn daughter_of_autumn_receives_the_protected_angels_point_before_harms_way() {
        let mut s = board(2);
        let [protected, other] = angels(&mut s);
        let daughter = daughter_of_autumn(&mut s, P1);
        let lightning = card(&mut s, P0, "Homing Lightning", Zone::Hand);
        let [way] = shields(&mut s);
        let mut r = s.build();
        r.cast(lightning).target_object(other).commit();
        pass_to_redirect_seat(&mut r, P1);
        announce_activation(&mut r, daughter, protected);
        resolve_top(&mut r);
        protect(&mut r, way, Player(P0), lightning);
        let creatures = [protected, other, daughter];
        paused(&mut r, lightning, &creatures, &[2]);

        // CR 616.1 + CR 614.9. P1 can move one point to Daughter first or
        // apply Harm's Way to the simultaneous damage to both Angels.
        let viewer = filter_state_for_viewer(r.state(), P1);
        let first = redirect(&viewer, Object(daughter));
        portions(
            operation_rows(&viewer, first),
            lightning,
            &[(protected, protected, 4, 1)],
        );
        portions(
            operation_rows(&viewer, redirect(&viewer, Player(P0))),
            lightning,
            &[(protected, protected, 4, 2), (other, other, 4, 2)],
        );
        order(&mut r, first);
        r = reload_redirect(&r);

        // CR 616.1f. Leave Daughter's point intact and redirect two from the other Angel.
        portions(
            rows(r.state(), Player(P0)),
            lightning,
            &[
                (protected, protected, 3, 2),
                (other, other, 4, 2),
                (protected, daughter, 1, 1),
            ],
        );
        let events = allocate(&mut r, Player(P0), |row| {
            2 * u32::from(row.recipient == Object(other))
        });
        settled(
            &r,
            &events,
            lightning,
            &[
                (Object(protected), 3),
                (Object(other), 2),
                (Object(daughter), 1),
                (Player(P0), 2),
            ],
        );
        // CR 120.3e + CR 120.3a. Each final recipient takes its own share.
        assert_eq!(creatures.map(|id| damage_marked(&r, id)), [3, 2, 1]);
        assert_eq!(r.life(P0), 18);
    }

    // CR 602.2b + CR 614.9. Resolve each Nomads activation above Staticaster,
    // then name Staticaster as the source for the shared shield.
    fn nomads_batch(
        mut s: GameScenario,
        other: Option<ObjectId>,
    ) -> (GameRunner, ObjectId, [ObjectId; 2]) {
        let source = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
        card(&mut s, P0, "Furnace of Rath", Zone::Battlefield);
        let [a, b] = [(); 2].map(|()| card(&mut s, P1, "Nomads en-Kor", Zone::Battlefield));
        let [way] = shields(&mut s);
        let mut r = s.build();
        activate(&mut r, source, a);
        for destination in std::iter::once(b).chain(other) {
            pass_to_redirect_seat(&mut r, P1);
            announce_activation(&mut r, a, destination);
            resolve_top(&mut r);
            assert_eq!(r.state().stack.len(), 1);
        }
        protect(&mut r, way, Player(P0), source);
        paused(&mut r, source, &[a, b], &[2]);
        (r, source, [a, b])
    }

    // CR 614.5 + CR 616.1f. Only B's original point can still double.
    // The point moved from A keeps Furnace's history through both redirects.
    #[test]
    fn local_redirect_preserves_origin_and_route_for_equal_hits_after_reload() {
        let (mut r, source, [a, b]) = nomads_batch(board(2), None);
        let WaitingFor::ReplacementChoice {
            player: P1,
            kind: ReplacementChoiceKind::DamageBatch,
            candidates,
            ..
        } = &r.state().waiting_for
        else {
            panic!("expected Furnace and both redirects");
        };
        let furnace = candidates
            .iter()
            .position(|candidate| {
                candidate.source_name == "Furnace of Rath"
                    && candidate.damage.as_ref().is_some_and(
                        |op| matches!(op.rows.as_slice(), [row] if row.recipient == Object(a)),
                    )
            })
            .expect("double A before selecting either redirect");
        order(&mut r, furnace);
        r = reload_redirect(&r);
        let nomads = operation(
            r.state(),
            |op| matches!(op.rows.as_slice(), [row] if row.recipient == Object(a) && row.incoming == 2),
        );
        order(&mut r, nomads);
        r = reload_redirect(&r);
        let way = redirect(r.state(), Player(P0));
        order(&mut r, way);
        r = reload_redirect(&r);
        assert_eq!(budgets(r.state()), [2]);
        let viewer = filter_state_for_viewer(r.state(), P1);
        let offered = rows(&viewer, Player(P0));
        assert_eq!(offered.len(), 3);
        let occurrence = |recipient, origin, via: &[ObjectId]| {
            offered
                .iter()
                .find(|row| {
                    row.recipient == Object(recipient)
                        && row.origin == Object(origin)
                        && row.via == via
                        && row.source == Some(source)
                        && row.incoming == 1
                })
                .expect("public origin and redirect path identify the point")
                .occurrence
        };
        let residual = occurrence(a, a, &[]);
        let original = occurrence(b, b, &[]);
        let child = occurrence(b, a, &[a]);
        for (chosen, on_b, on_player) in [(child, 2, 2), (original, 1, 3)] {
            let mut live = reload_redirect(&r);
            let events = allocate(&mut live, Player(P0), |row| {
                u32::from(row.occurrence == residual || row.occurrence == chosen)
            });
            settled(
                &live,
                &events,
                source,
                &[(Object(b), on_b), (Player(P0), on_player)],
            );
            assert_eq!(live.life(P0), 20 - on_player as i32);
            // CR 704.5g. B takes lethal damage in both branches.
            assert_eq!(live.state().objects[&a].zone, Zone::Battlefield);
            assert_eq!(damage_marked(&live, a), 0);
            assert_eq!(live.state().objects[&b].zone, Zone::Graveyard);
        }
    }

    // CR 616.1e + CR 614.9. A has just one point, so the first local
    // redirect chosen determines where it goes. Double B first and spend
    // Harm's Way on B's two points to isolate that destination.
    #[test]
    fn joint_order_distinguishes_two_local_destinations_on_the_same_hit() {
        let mut s = board(2);
        let bear = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let (mut r, source, [a, b]) = nomads_batch(s, Some(bear));
        let furnace = local(r.state(), b);
        order(&mut r, furnace);
        r = reload_redirect(&r);
        let viewer = filter_state_for_viewer(r.state(), P1);
        let [to_b, to_bear] = [b, bear].map(|destination| {
            operation(&viewer, |op| {
                op.destination == Some(Object(destination))
                    && matches!(op.rows.as_slice(), [row] if row.recipient == Object(a)
                        && row.incoming == 1 && row.max == 1)
            })
        });
        assert_ne!(to_b, to_bear);
        for (index, destination, survivor) in [(to_b, b, bear), (to_bear, bear, b)] {
            let mut live = reload_redirect(&r);
            order(&mut live, index);
            live = reload_redirect(&live);
            let way = redirect(live.state(), Player(P0));
            order(&mut live, way);
            live = reload_redirect(&live);
            let offered = rows(live.state(), Player(P0));
            assert_eq!(offered.len(), 2);
            assert!(offered
                .iter()
                .any(|row| row.recipient == Object(destination) && row.incoming == 1));
            assert!(offered
                .iter()
                .any(|row| row.recipient == Object(b) && row.incoming == 2));
            let events = allocate(
                &mut live,
                Player(P0),
                |row| {
                    if row.incoming == 2 {
                        2
                    } else {
                        0
                    }
                },
            );
            // CR 614.5 + CR 704.5g. Only the local redirect still doubles.
            settled(
                &live,
                &events,
                source,
                &[(Object(destination), 2), (Player(P0), 2)],
            );
            assert_eq!(live.life(P0), 18);
            assert_eq!(live.state().objects[&destination].zone, Zone::Graveyard);
            for id in [a, survivor] {
                assert_eq!(live.state().objects[&id].zone, Zone::Battlefield);
                assert_eq!(damage_marked(&live, id), 0);
            }
        }
    }

    // CR 614.5 + CR 616.2. The child of A already doubled. B's original
    // portion has yet to see Furnace, even though both now have recipient B.
    #[test]
    fn original_and_redirected_damage_on_one_creature_use_distinct_opaque_ids() {
        for doubled in [false, true] {
            let mut s = board(2);
            let ids = angels(&mut s);
            let [a, b] = ids;
            if doubled {
                card(&mut s, P0, "Furnace of Rath", Zone::Battlefield);
            }
            let (mut r, lightning) = two_shields(s, a, Object(b));
            paused(&mut r, lightning, &ids, &[2, 2]);
            if doubled {
                let index = local(r.state(), a);
                order(&mut r, index);
                r = reload_redirect(&r);
            }
            let index = redirect(r.state(), Object(b));
            order(&mut r, index);
            r = reload_redirect(&r);
            let first = rows(r.state(), Object(b));
            assert_eq!(first.len(), 2);
            let initial = if doubled { 8 } else { 4 };
            for row in first {
                assert_eq!(
                    row.incoming,
                    if row.recipient == Object(a) {
                        initial
                    } else {
                        4
                    }
                );
            }
            allocate(&mut r, Object(b), |row| {
                if row.recipient == Object(a) {
                    2
                } else {
                    0
                }
            });
            r = reload_redirect(&r);
            if doubled {
                let index = redirect(r.state(), Player(P0));
                order(&mut r, index);
                r = reload_redirect(&r);
            }
            assert_eq!(budgets(r.state()), [2]);
            assert_eq!(ids.map(|id| damage_marked(&r, id)), [0, 0]);
            let offered = rows(r.state(), Player(P0));
            assert_eq!(offered.len(), 3);
            let occurrence = |recipient, origin, amount| {
                offered
                    .iter()
                    .find(|row| {
                        row.recipient == Object(recipient)
                            && row.origin == Object(origin)
                            && row.incoming == amount
                            && row.source == Some(lightning)
                    })
                    .expect("distinct damage history")
                    .occurrence
            };
            occurrence(a, a, initial - 2);
            let original = occurrence(b, b, 4);
            let child = occurrence(b, a, 2);
            assert_ne!(child, original);
            for chosen in [original, child] {
                let mut live = reload_redirect(&r);
                let action = division(live.state(), Player(P0), |row| {
                    if row.occurrence == chosen {
                        2
                    } else {
                        0
                    }
                });
                let reply = issued(live.state(), P1, &action);
                assert!(
                    matches!(&reply.response, InteractionResponse::AssignAmounts { assignments } if assignments.len() == 1 && assignments[0].amount == 2)
                );
                let applied = submit_interaction(live.state_mut(), P1, reply).unwrap();
                assert_eq!(applied.action, action);
                let (on_b, on_p0) = match (doubled, chosen == child) {
                    (false, _) => (4, 2),
                    (true, true) => (8, 2),
                    (true, false) => (6, 4),
                };
                let expected = [
                    (Object(a), initial - 2),
                    (Object(b), on_b),
                    (Player(P0), on_p0),
                ];
                settled(&live, &applied.result.events, lightning, &expected);
                let mut replay = reload_redirect(&r);
                let replayed = replay_step(&mut replay, 0, applied.action);
                settled(&replay, &replayed, lightning, &expected);
                assert_eq!(live.life(P0), 20 - on_p0 as i32);
                // CR 704.5g. Without Furnace A survives the residual two.
                assert_eq!(live.state().objects[&b].zone, Zone::Graveyard);
                if doubled {
                    assert_eq!(live.state().objects[&a].zone, Zone::Graveyard);
                } else {
                    assert_eq!(live.state().objects[&a].zone, Zone::Battlefield);
                    assert_eq!(damage_marked(&live, a), 2);
                }
            }
            if !doubled {
                let events = allocate(&mut r, Player(P0), |row| {
                    u32::from(row.recipient == Object(b))
                });
                settled(
                    &r,
                    &events,
                    lightning,
                    &[(Object(a), 2), (Object(b), 4), (Player(P0), 2)],
                );
            }
        }
    }

    fn passage(r: &mut GameRunner, player: PlayerId, spell: ObjectId, target: ObjectId) {
        pass_to_redirect_seat(r, player);
        r.cast(spell).target_object(target).commit();
        resolve_top(r);
        assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
    }

    fn competing(prevention: &str, count: usize) -> (GameRunner, ObjectId, [ObjectId; 2]) {
        let mut s = board(2);
        let ids = angels(&mut s);
        let lightning = card(&mut s, P0, "Homing Lightning", Zone::Hand);
        let [way] = shields(&mut s);
        let spells: Vec<_> = ids
            .iter()
            .take(count)
            .map(|id| (card(&mut s, P1, prevention, Zone::Hand), *id))
            .collect();
        let mut r = s.build();
        for (spell, id) in spells {
            passage(&mut r, P1, spell, id);
        }
        r.cast(lightning).target_object(ids[0]).commit();
        protect(&mut r, way, Player(P0), lightning);
        paused(&mut r, lightning, &ids, &[2]);
        (r, lightning, ids)
    }

    fn dinosaurs<const N: usize>() -> (GameScenario, [ObjectId; N], [ObjectId; 2]) {
        let mut s = board(2);
        let hosts = std::array::from_fn(|_| card(&mut s, P1, "Temple Altisaur", Zone::Battlefield));
        let pair = [(); 2].map(|_| card(&mut s, P1, "Colossal Dreadmaw", Zone::Battlefield));
        (s, hosts, pair)
    }

    #[derive(Clone, Copy)]
    enum ResumeMode {
        Live,
        Reload,
    }

    impl ResumeMode {
        fn resume(self, r: &mut GameRunner) {
            if let Self::Reload = self {
                *r = reload_redirect(r);
            }
        }
    }

    // CR 614.9. Check the same occurrences before ordering and at allocation.
    fn move_two(
        r: &mut GameRunner,
        events: &mut Vec<GameEvent>,
        source: ObjectId,
        [a, b]: [ObjectId; 2],
        to: TargetRef,
        incoming: &[(ObjectId, ObjectId, u32, u32)],
        mode: ResumeMode,
    ) {
        let index = redirect(r.state(), to.clone());
        let offered = operation_rows(r.state(), index).to_vec();
        portions(&offered, source, incoming);
        let remaining = budgets(r.state());
        events.extend(order(r, index));
        mode.resume(r);
        undelivered(r, events, [a, b], &remaining);
        assert_eq!(rows(r.state(), to.clone()), offered);
        events.extend(allocate(r, to, |row| {
            if row.recipient == Object(a) {
                2
            } else {
                0
            }
        }));
    }

    // CR 608.2f + CR 700.1 + CR 614.9 + CR 615.10. One source deals
    // two to A and six to B. Prevention removes one and five respectively.
    #[test]
    fn altisaur_prevents_original_and_redirected_lightning_together() {
        for target in 0..2 {
            let (mut s, [host], ids) = dinosaurs::<1>();
            let [a, b] = [ids[target], ids[1 - target]];
            let spell = card(&mut s, P0, "Homing Lightning", Zone::Hand);
            let [way] = shields(&mut s);
            let mut r = s.build();
            r.cast(spell).target_object(a).commit();
            protect(&mut r, way, Object(b), spell);
            let mut events = paused(&mut r, spell, &ids, &[2]);
            for id in ids {
                let index = static_operation(r.state(), P1, host, id);
                portions(operation_rows(r.state(), index), spell, &[(id, id, 4, 3)]);
            }
            move_two(
                &mut r,
                &mut events,
                spell,
                [a, b],
                Object(b),
                &[(a, a, 4, 2), (b, b, 4, 2)],
                ResumeMode::Reload,
            );
            assert_eq!(ids.map(|id| damage_marked(&r, id)), [1, 1]);
            assert!(ids
                .iter()
                .all(|id| r.state().objects[id].zone == Zone::Battlefield));
            assert_eq!([r.life(P0), r.life(P1)], [20, 20]);
            settled(&r, &events, spell, &[(Object(a), 1), (Object(b), 1)]);
            prevention_done(&r, &events, spell, &[(Object(a), 1), (Object(b), 5)]);
        }
    }

    fn second_way_done(
        r: &GameRunner,
        events: &[GameEvent],
        spell: ObjectId,
        [a, b]: [ObjectId; 2],
        marked: u32,
        prevented: u32,
    ) {
        assert_eq!([r.life(P0), r.life(P1)], [18, 20]);
        assert_eq!([a, b].map(|id| damage_marked(r, id)), [0, marked]);
        assert!([a, b]
            .iter()
            .all(|id| r.state().objects[id].zone == Zone::Battlefield));
        settled(r, events, spell, &[(Object(b), marked), (Player(P0), 2)]);
        prevention_done(r, events, spell, &[(Object(b), prevented)]);
    }

    // CR 615.6 + CR 615.10 + CR 616.1f. B's original survivor has
    // already seen this host when the two new points arrive from A.
    #[test]
    fn altisaur_applied_before_redirect_only_sees_new_damage_on_rescan() {
        for mode in [ResumeMode::Live, ResumeMode::Reload] {
            let (s, [host], ids @ [a, b]) = dinosaurs::<1>();
            let (mut r, spell) = two_shields(s, a, Object(b));
            let mut events = paused(&mut r, spell, &ids, &[2, 2]);
            let first = static_operation(r.state(), P1, host, b);
            portions(operation_rows(r.state(), first), spell, &[(b, b, 4, 3)]);
            events.extend(order(&mut r, first));
            mode.resume(&mut r);
            undelivered(&r, &events, ids, &[2, 2]);
            move_two(
                &mut r,
                &mut events,
                spell,
                ids,
                Object(b),
                &[(a, a, 4, 2), (b, b, 1, 1)],
                mode,
            );
            mode.resume(&mut r);
            undelivered(&r, &events, ids, &[2]);
            let next = static_operation(r.state(), P1, host, b);
            let offered = operation_rows(r.state(), next);
            portions(offered, spell, &[(a, b, 2, 1)]);
            if let ResumeMode::Reload = mode {
                let reply = issued(
                    r.state(),
                    P1,
                    &GameAction::ChooseReplacement { index: next },
                );
                let mut stale = reload_redirect(&r);
                let frame = stale
                    .state_mut()
                    .active_ability_continuation_frame_mut()
                    .unwrap();
                let batch = frame
                    .pending
                    .chain
                    .context
                    .parked_damage_batch
                    .as_mut()
                    .unwrap();
                let child = batch
                    .deferred
                    .iter_mut()
                    .find(|leg| leg.occurrence.as_ref().unwrap().id == offered[0].occurrence)
                    .unwrap();
                child.amount = 3;
                reject(&mut stale, P1, reply);
                assert!(PersistedGameState::capture(stale.state().clone())
                    .into_game_state()
                    .is_err());
            }
            events.extend(order(&mut r, next));
            mode.resume(&mut r);
            undelivered(&r, &events, ids, &[2]);
            move_two(
                &mut r,
                &mut events,
                spell,
                ids,
                Player(P0),
                &[(a, a, 2, 2), (b, b, 1, 1), (a, b, 1, 1)],
                mode,
            );
            second_way_done(&r, &events, spell, ids, 2, 4);
        }
    }

    // CR 615.10 + CR 616.1f. Either host must act on both B occurrences
    // together. The other host cannot take a turn between the two shares.
    #[test]
    fn two_altisaurs_offer_one_operation_per_host_for_converged_damage() {
        let (s, hosts, ids @ [a, b]) = dinosaurs::<2>();
        let (mut r, spell) = two_shields(s, a, Object(b));
        let mut events = paused(&mut r, spell, &ids, &[2, 2]);
        move_two(
            &mut r,
            &mut events,
            spell,
            ids,
            Object(b),
            &[(a, a, 4, 2), (b, b, 4, 2)],
            ResumeMode::Reload,
        );
        r = reload_redirect(&r);
        undelivered(&r, &events, ids, &[2]);
        let way = redirect(r.state(), Player(P0));
        let all = operation_rows(r.state(), way);
        portions(all, spell, &[(a, a, 2, 2), (b, b, 4, 2), (a, b, 2, 2)]);
        for host in hosts {
            let index = static_operation(r.state(), P1, host, b);
            let group = operation_rows(r.state(), index);
            portions(group, spell, &[(b, b, 4, 4), (a, b, 2, 1)]);
            for row in group {
                assert!(all.iter().any(|other| other.occurrence == row.occurrence
                    && other.origin == row.origin
                    && other.recipient == row.recipient));
            }
            let mut branch = reload_redirect(&r);
            let mut delivered = events.clone();
            delivered.extend(order(&mut branch, index));
            branch = reload_redirect(&branch);
            undelivered(&branch, &delivered, ids, &[2]);
            let WaitingFor::ReplacementChoice { candidates, .. } = &branch.state().waiting_for
            else {
                panic!("the second Way still competes with prevention on A")
            };
            for candidate in candidates {
                let op = candidate.damage.as_ref().unwrap();
                if op.destination.is_none() && op.rows.iter().any(|row| row.recipient == Object(b))
                {
                    assert_ne!(candidate.source_id, host);
                    assert!(hosts.contains(&candidate.source_id));
                    portions(&op.rows, spell, &[(a, b, 1, 0)]);
                }
            }
            move_two(
                &mut branch,
                &mut delivered,
                spell,
                ids,
                Player(P0),
                &[(a, a, 2, 2), (a, b, 1, 1)],
                ResumeMode::Reload,
            );
            second_way_done(&branch, &delivered, spell, ids, 1, 5);
        }
    }

    // CR 615.10 + CR 616.1f. Prevent on each Dinosaur before redirecting.
    // Two single points force the split. Two pairs still require a choice.
    #[test]
    fn static_prevention_max_matches_each_application_after_reload() {
        for (host, max, marked, redirected) in [
            ("Temple Altisaur", 3, 0, 2),
            ("Gisela, Blade of Goldnight", 2, 1, 4),
        ] {
            let mut s = board(2);
            card(&mut s, P1, host, Zone::Battlefield);
            let ids = [(); 2].map(|_| card(&mut s, P1, "Colossal Dreadmaw", Zone::Battlefield));
            let lightning = card(&mut s, P0, "Homing Lightning", Zone::Hand);
            let [way] = shields(&mut s);
            let mut r = s.build();
            r.cast(lightning).target_object(ids[0]).commit();
            protect(&mut r, way, Player(P0), lightning);
            paused(&mut r, lightning, &ids, &[2]);

            let mut events = Vec::new();
            for id in ids {
                let index = operation(r.state(), |op| {
                    if op.destination.is_some() {
                        return false;
                    }
                    let [row] = op.rows.as_slice() else {
                        panic!("one row per Dinosaur")
                    };
                    assert_eq!(row.source, Some(lightning));
                    assert_eq!((row.incoming, row.max), (4, max), "{host}");
                    row.recipient == Object(id)
                });
                events.extend(order(&mut r, index));
            }
            if marked > 0 {
                events.extend(allocate(&mut r, Player(P0), |_| 1));
            }
            let [a, b] = ids;
            settled(
                &r,
                &events,
                lightning,
                &[
                    (Object(a), marked),
                    (Object(b), marked),
                    (Player(P0), redirected),
                ],
            );
            for id in ids {
                assert_eq!(damage_marked(&r, id), marked);
                assert!(events.iter().any(|e| matches!(e, GameEvent::DamagePrevented { target: Object(victim), amount, .. } if *victim == id && *amount == max)));
            }
        }
    }

    // CR 615.7 + CR 616.1f. The finite shield leaves one point on A
    // eligible for redirection. Unlimited prevention leaves none.
    #[test]
    fn noncombat_prevention_limit_survives_reload() {
        for (spell, max, damage_b) in [("Test of Faith", 3, 3), ("Shielded Passage", 4, 2)] {
            let (mut r, lightning, [a, b]) = competing(spell, 1);
            let prevention = |state: &GameState| {
                operation(state, |op| {
                    if op.destination.is_some() {
                        return false;
                    }
                    let [row] = op.rows.as_slice() else {
                        panic!("one prevention row for {spell}");
                    };
                    assert_eq!(row.source, Some(lightning));
                    assert_eq!(row.recipient, Object(a));
                    assert_eq!((row.incoming, row.max), (4, max), "{spell}");
                    true
                })
            };
            let index = prevention(r.state());
            r = reload_redirect(&r);
            assert_eq!(prevention(r.state()), index);
            let mut events = order(&mut r, index);
            if max == 3 {
                events.extend(allocate(&mut r, Player(P0), |_| 1));
                assert_eq!(counters(&r, a), 3);
            }
            settled(
                &r,
                &events,
                lightning,
                &[(Object(b), damage_b), (Player(P0), 2)],
            );
            assert_eq!(damage_marked(&r, a), 0);
            assert_eq!(r.life(P0), 18);
        }
    }

    // CR 616.1e + CR 616.1f. Preventing A first forces both points off B.
    // Redirecting first allows a split before preventing A's remainder.
    #[test]
    fn prevention_and_redirect_are_distinct_next_operations() {
        let (r, lightning, [a, b]) = competing("Shielded Passage", 1);
        for prevent_first in [true, false] {
            let mut live = reload_redirect(&r);
            let (events, prevented, damage) = if prevent_first {
                (order(&mut live, local(r.state(), a)), 4, 2)
            } else {
                order(&mut live, redirect(r.state(), Player(P0)));
                live = reload_redirect(&live);
                original_rows(live.state(), Player(P0), lightning, &[a, b], 4);
                (allocate(&mut live, Player(P0), |_| 1), 3, 3)
            };
            settled(
                &live,
                &events,
                lightning,
                &[(Object(b), damage), (Player(P0), 2)],
            );
            assert_eq!([a, b].map(|id| damage_marked(&live, id)), [0, damage]);
            assert_eq!(live.life(P0), 18);
            assert!(events.iter().any(|e| matches!(e, GameEvent::DamagePrevented { target: Object(id), amount, .. } if *id == a && *amount == prevented)));
        }
    }

    // CR 101.4c + CR 616.1. Both local operations have the same printed
    // text. Choose the second creature's protection first, then the cap on A.
    #[test]
    fn second_passage_first_preserves_the_remaining_local_choice() {
        let (mut r, lightning, [a, b]) = competing("Shielded Passage", 2);
        let index = local(r.state(), b);
        assert_ne!(index, local(r.state(), a));
        order(&mut r, index);
        r = reload_redirect(&r);
        assert_redirect_damage_choice(
            &r,
            P1,
            lightning,
            r.state().objects[&lightning].incarnation,
            Object(a),
            4,
        );
        let WaitingFor::ReplacementChoice {
            kind: ReplacementChoiceKind::Order,
            candidates,
            ..
        } = &r.state().waiting_for
        else {
            panic!("the sole remaining contest belongs to A");
        };
        let index = candidates
            .iter()
            .position(|c| c.source_id != a)
            .expect("floating redirect");
        let events = order(&mut r, index);
        settled(&r, &events, lightning, &[(Player(P0), 2)]);
        assert_eq!(r.life(P0), 18);
        for (id, prevented) in [(a, 2), (b, 4)] {
            assert_eq!(damage_marked(&r, id), 0);
            assert!(events.iter().any(|e| matches!(e, GameEvent::DamagePrevented { target: Object(host), amount, .. } if *host == id && *amount == prevented)));
        }
    }

    // CR 101.4d + CR 616.2. P0's newly affected Bear orders its two Passages
    // before P1 can make the outstanding Passage/redirect choice on the Angels.
    #[test]
    fn redirected_child_restarts_apnap_before_the_second_cap() {
        let mut s = board(2);
        let [a, b] = angels(&mut s);
        let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let passes = [(); 2].map(|_| card(&mut s, P0, "Shielded Passage", Zone::Hand));
        let third = card(&mut s, P1, "Shielded Passage", Zone::Hand);
        let lightning = card(&mut s, P0, "Homing Lightning", Zone::Hand);
        let [first, second] = shields(&mut s);
        for _ in 0..2 {
            s.add_basic_land(P0, engine::types::mana::ManaColor::White);
        }
        let mut r = s.build();
        for spell in passes {
            passage(&mut r, P0, spell, bear);
        }
        passage(&mut r, P1, third, a);
        r.cast(lightning).target_object(a).commit();
        let pin = r.state().objects[&lightning].incarnation;
        protect(&mut r, first, Object(bear), lightning);
        protect(&mut r, second, Player(P0), lightning);
        paused(&mut r, lightning, &[a, b, bear], &[2, 2]);
        let index = redirect(r.state(), Object(bear));
        order(&mut r, index);
        r = reload_redirect(&r);
        allocate(&mut r, Object(bear), |row| {
            if row.recipient == Object(a) {
                2
            } else {
                0
            }
        });
        r = reload_redirect(&r);
        assert_redirect_damage_choice(&r, P0, lightning, pin, Object(bear), 2);
        assert_eq!(budgets(r.state()), [2]);
        let reply = issued(r.state(), P0, &GameAction::ChooseReplacement { index: 1 });
        submit_interaction(r.state_mut(), P0, reply).unwrap();
        r = reload_redirect(&r);
        assert_eq!(r.life(P0), 20);
        let index = local(r.state(), a);
        let events = order(&mut r, index);
        settled(&r, &events, lightning, &[(Player(P0), 2), (Object(b), 2)]);
        assert_eq!(r.life(P0), 18);
        assert_eq!([a, b, bear].map(|id| damage_marked(&r, id)), [0, 2, 0]);
        assert!(budgets(r.state()).is_empty());
    }

    // CR 701.14a/d + CR 614.9 + CR 615.7: Reflect Damage and Pariah
    // route the Nighthawk's fight damage back to it. Its controller
    // chooses which incoming source spends each point of Test of Faith.
    #[test]
    fn fight_prevention_can_cover_either_dealer_after_two_whole_redirects() {
        let mut s = board(2);
        let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let hawk = card(&mut s, P1, "Vampire Nighthawk", Zone::Battlefield);
        let pariah = s
            .add_enchantment_from_oracle(P1, "Pariah", PARIAH)
            .with_subtypes(vec!["Aura"])
            .id();
        let prey = card(&mut s, P0, "Prey Upon", Zone::Hand);
        let faith = card(&mut s, P1, "Test of Faith", Zone::Hand);
        let reflect = card(&mut s, P1, "Reflect Damage", Zone::Hand);
        let mut r = s.build();
        engine::game::effects::attach::attach_to(r.state_mut(), pariah, hawk);
        for (seat, color) in [
            (P0, ManaType::Green),
            (P1, ManaType::Red),
            (P1, ManaType::White),
            (P1, ManaType::White),
        ] {
            r.state_mut()
                .add_mana_to_pool(seat, ManaUnit::new(color, ObjectId(0), false, vec![]))
                .unwrap();
        }
        r.cast(prey).target_objects(&[bear, hawk]).commit();
        passage(&mut r, P1, faith, hawk);
        pass_to_redirect_seat(&mut r, P1);
        r.cast(reflect).commit();
        resolve_top(&mut r);
        r.act(GameAction::ChooseDamageSource { source: hawk })
            .unwrap();
        resolve_top(&mut r);
        bind(&mut r);
        for (prevent, dealer) in [(hawk, bear), (bear, hawk)] {
            let mut branch = reload_redirect(&r);
            for remaining in [2, 1] {
                let index = operation(branch.state(), |op| {
                    matches!(op.rows.as_slice(), [row]
                    if row.source == Some(prevent) && row.recipient == Object(hawk)
                        && (row.incoming, row.max) == (remaining, 1))
                });
                let events = order(&mut branch, index);
                if remaining == 2 {
                    assert!(!events
                        .iter()
                        .any(|e| matches!(e, GameEvent::DamageDealt { .. })));
                    branch = reload_redirect(&branch);
                } else {
                    settled(&branch, &events, dealer, &[(Object(hawk), 1)]);
                    let prevented: Vec<_> = events
                        .iter()
                        .filter_map(|event| match event {
                            GameEvent::DamagePrevented {
                                target: Object(id),
                                amount,
                                ..
                            } if *id == hawk => Some(*amount),
                            _ => None,
                        })
                        .collect();
                    assert_eq!(prevented, [3]);
                }
            }
            // CR 702.2b + CR 702.15b: only an unprevented point from
            // Nighthawk has deathtouch and grants life.
            if dealer == hawk {
                assert_eq!(branch.state().objects[&hawk].zone, Zone::Graveyard);
                assert_eq!(branch.life(P1), 21);
            } else {
                assert_eq!(branch.state().objects[&hawk].zone, Zone::Battlefield);
                assert_eq!(damage_marked(&branch, hawk), 1);
                assert_eq!(counters(&branch, hawk), 3);
                assert_eq!(branch.life(P1), 20);
            }
        }
    }

    // CR 113.7a + CR 608.2h: redirect to the source's last controller
    // on the battlefield even after it reaches its owner's graveyard.
    #[test]
    fn reflect_damage_uses_the_departed_sources_last_controller() {
        let mut s = board(2);
        let source = card(&mut s, P1, "Izzet Staticaster", Zone::Battlefield);
        let [a, b] = [(); 2].map(|()| card(&mut s, P1, "Grizzly Bears", Zone::Battlefield));
        let steal = card(&mut s, P0, "Act of Treason", Zone::Hand);
        let reflect = card(&mut s, P1, "Reflect Damage", Zone::Hand);
        let murder = card(&mut s, P1, "Murder", Zone::Hand);
        let mut r = s.build();
        r.cast(steal).target_object(source).resolve();
        assert_eq!(r.state().objects[&source].controller, P0);
        activate(&mut r, source, a);
        pass_to_redirect_seat(&mut r, P1);
        r.state_mut()
            .add_mana_to_pool(P1, ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .unwrap();
        r.cast(reflect).commit();
        resolve_top(&mut r);
        r.act(GameAction::ChooseDamageSource { source }).unwrap();
        pass_to_redirect_seat(&mut r, P1);
        for _ in 0..3 {
            r.state_mut()
                .add_mana_to_pool(
                    P1,
                    ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
                )
                .unwrap();
        }
        r.cast(murder).target_object(source).commit();
        resolve_top(&mut r);
        assert_eq!(r.state().objects[&source].zone, Zone::Graveyard);
        let mut r = reload_redirect(&r);
        let events = resolve_top(&mut r);
        settled(&r, &events, source, &[(Player(P0), 2)]);
        assert_eq!((r.life(P0), r.life(P1)), (18, 20));
        assert_eq!((damage_marked(&r, a), damage_marked(&r, b)), (0, 0));
    }

    // CR 400.7 + CR 609.7a: a whole redirect cannot follow a chosen
    // permanent through exile, even if it returns with the same object ID.
    #[test]
    fn reflect_damage_does_not_follow_a_returned_staticaster() {
        let mut s = board(2);
        let source = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
        let [a, b] = [(); 2].map(|()| card(&mut s, P1, "Grizzly Bears", Zone::Battlefield));
        let reflect = card(&mut s, P1, "Reflect Damage", Zone::Hand);
        let blink = card(&mut s, P0, "Cloudshift", Zone::Hand);
        let mut r = s.build();
        pass_to_redirect_seat(&mut r, P1);
        r.state_mut()
            .add_mana_to_pool(P1, ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .unwrap();
        r.cast(reflect).resolve();
        r.act(GameAction::ChooseDamageSource { source }).unwrap();
        assert_eq!(r.state().objects[&reflect].zone, Zone::Graveyard);
        let old = r.state().objects[&source].incarnation;
        add_white_mana(&mut r);
        r.cast(blink).target_object(source).resolve();
        assert_ne!(r.state().objects[&source].incarnation, old);
        let mut r = reload_redirect(&r);
        activate(&mut r, source, a);
        let events = resolve_top(&mut r);
        settled(&r, &events, source, &[(Object(a), 1), (Object(b), 1)]);
        assert_eq!(r.life(P0), 20);
    }

    // CR 400.7 + CR 614.9 + CR 704.5g: a finite redirect with no source
    // choice still refers to the original destination after a zone change.
    #[test]
    fn staticaster_cannot_redirect_to_a_returned_creature() {
        for blink in [false, true] {
            let mut s = board(2);
            let source = card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield);
            let [a, b] = [(); 2].map(|()| card(&mut s, P1, "Nomads en-Kor", Zone::Battlefield));
            let bear = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
            let escape = card(&mut s, P1, "Cloudshift", Zone::Hand);
            let mut r = s.build();
            pass_to_redirect_seat(&mut r, P1);
            announce_activation(&mut r, b, bear);
            resolve_top(&mut r);
            let pin = r.state().objects[&bear].incarnation;
            if blink {
                pass_to_redirect_seat(&mut r, P1);
                r.cast(escape).target_object(bear).commit();
                resolve_top(&mut r);
                assert_ne!(r.state().objects[&bear].incarnation, pin);
            }
            assert_eq!(r.state().objects[&bear].zone, Zone::Battlefield);
            let mut r = reload_redirect(&r);
            activate(&mut r, source, a);
            let events = resolve_top(&mut r);
            let second = if blink { b } else { bear };
            settled(&r, &events, source, &[(Object(a), 1), (Object(second), 1)]);
            assert_eq!(r.state().objects[&a].zone, Zone::Graveyard);
            assert_eq!(
                r.state().objects[&b].zone,
                if blink {
                    Zone::Graveyard
                } else {
                    Zone::Battlefield
                }
            );
            assert_eq!(damage_marked(&r, bear), if blink { 0 } else { 1 });
        }
    }

    // CR 400.7 + CR 614.9 + CR 702.26b. Returning with the same object ID
    // is no more a legal destination than being phased out.
    #[test]
    fn absent_or_reentered_destination_leaves_both_original_hits() {
        for (trick, color) in [
            ("Cloudshift", ManaType::White),
            ("Slip Out the Back", ManaType::Blue),
        ] {
            let mut s = board(2);
            let [a, b] = angels(&mut s);
            let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
            let spell = card(&mut s, P0, "Homing Lightning", Zone::Hand);
            let escape = card(&mut s, P0, trick, Zone::Hand);
            let [way] = shields(&mut s);
            let mut r = s.build();
            r.cast(spell).target_object(a).commit();
            protect(&mut r, way, Object(bear), spell);
            let pin = r.state().objects[&bear].incarnation;
            assert_eq!(budgets(r.state()), [2]);
            assert!(r
                .state_mut()
                .add_mana_to_pool(P0, ManaUnit::new(color, ObjectId(0), false, vec![]))
                .is_some());
            r.cast(escape).target_object(bear).commit();
            resolve_top(&mut r);
            assert_eq!(r.state().objects[&escape].zone, Zone::Graveyard);
            let target = &r.state().objects[&bear];
            assert_eq!(target.zone, Zone::Battlefield);
            if trick == "Cloudshift" {
                assert_ne!(target.incarnation, pin);
            } else {
                assert!(!target.is_phased_in());
            }
            r = reload_redirect(&r);
            let events = resolve_top(&mut r);
            settled(&r, &events, spell, &[(Object(a), 4), (Object(b), 4)]);
            assert_eq!(damage_marked(&r, bear), 0);
            assert_eq!(r.state().objects[&a].zone, Zone::Graveyard);
            assert_eq!(r.state().objects[&b].zone, Zone::Graveyard);
        }
    }

    // CR 609.7a + CR 400.7 + CR 514.2. The chosen permanent remains distinct
    // from an identical dealer, a new incarnation, and a later turn's source.
    #[test]
    fn only_the_named_permanent_this_turn_can_use_the_budget() {
        let mut s = board(2);
        s.at_phase(Phase::End);
        let [source, other] =
            [(); 2].map(|_| card(&mut s, P0, "Izzet Staticaster", Zone::Battlefield));
        let [a, b] = angels(&mut s);
        let [way] = shields(&mut s);
        let blink = card(&mut s, P0, "Cloudshift", Zone::Hand);
        s.with_library_top(P1, &["Grizzly Bears"]);
        let mut r = s.build();
        protect(&mut r, way, Player(P0), source);
        let mut original = reload_redirect(&r);
        let mut returned = reload_redirect(&r);
        let pin = r.state().objects[&source].incarnation;
        add_white_mana(&mut returned);
        returned.cast(blink).target_object(source).resolve();
        assert_ne!(returned.state().objects[&source].incarnation, pin);
        assert_eq!(returned.state().objects[&source].zone, Zone::Battlefield);
        let mut later = reload_redirect(&r);
        later.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(later.state().active_player, P1);
        assert!(budgets(later.state()).is_empty());
        pass_to_redirect_seat(&mut later, P0);

        for (live, dealer) in [
            (&mut r, other),
            (&mut returned, source),
            (&mut later, source),
        ] {
            activate(live, dealer, a);
            let events = resolve_top(live);
            assert_eq!(live.life(P0), 20);
            assert_eq!([a, b].map(|id| damage_marked(live, id)), [1, 1]);
            assert_eq!(events.iter().filter(|e| matches!(e, GameEvent::DamageDealt { source_id, amount: 1, .. } if *source_id == dealer)).count(), 2);
            assert!(live.state().stack.is_empty() && live.state().resolution_stack.is_empty());
            assert!(
                matches!(live.state().waiting_for, WaitingFor::Priority { player } if player == live.state().active_player)
            );
        }
        assert_eq!(budgets(r.state()), [2]);
        activate(&mut original, source, a);
        let events = resolve_top(&mut original);
        settled(&original, &events, source, &[(Player(P0), 2)]);
        assert_eq!(original.life(P0), 18);
    }

    // CR 609.7a. Choosing the permanent spell protects against the permanent
    // it becomes. CR 113.7a + CR 608.2h. After activation, a blink leaves the
    // ability dealing damage from that old incarnation, not the returned one.
    #[test]
    fn chosen_stack_permanent_and_its_activation_keep_the_original_dealer() {
        let mut s = board(2);
        let [a, b] = angels(&mut s);
        let source = card(&mut s, P0, "Izzet Staticaster", Zone::Hand);
        let blink = card(&mut s, P0, "Cloudshift", Zone::Hand);
        let [way] = shields(&mut s);
        s.add_basic_land(P0, engine::types::mana::ManaColor::Blue);
        let mut r = s.build();
        r.cast(source).commit();
        protect(&mut r, way, Player(P0), source);
        resolve_top(&mut r);
        assert_eq!(r.state().objects[&source].zone, Zone::Battlefield);
        let pin = r.state().objects[&source].incarnation;
        activate(&mut r, source, a);
        let mut blinked = reload_redirect(&r);
        add_white_mana(&mut blinked);
        blinked.cast(blink).target_object(source).commit();
        resolve_top(&mut blinked);
        assert_ne!(blinked.state().objects[&source].incarnation, pin);
        for live in [&mut r, &mut blinked] {
            let events = resolve_top(live);
            settled(live, &events, source, &[(Player(P0), 2)]);
            assert_eq!(live.life(P0), 18);
            assert_eq!([a, b].map(|id| damage_marked(live, id)), [0, 0]);
        }
    }

    // CR 104.3a + CR 800.4a + CR 614.9. A departed player cannot receive
    // redirected damage. The unanswered allocation must retire automatically.
    #[test]
    fn conceding_destination_restores_original_damage_without_an_answer() {
        let mut s = board(3);
        let ids = angels(&mut s);
        let [a, b] = ids;
        let spell = card(&mut s, P0, "Homing Lightning", Zone::Hand);
        let [way] = shields(&mut s);
        let mut r = s.build();
        r.cast(spell).target_object(a).commit();
        protect(&mut r, way, Player(P2), spell);
        paused(&mut r, spell, &ids, &[2]);
        original_rows(r.state(), Player(P2), spell, &ids, 4);
        let result = r.act(GameAction::Concede { player_id: P2 }).unwrap();
        settled(&r, &result.events, spell, &[(Object(a), 4), (Object(b), 4)]);
        assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
        for id in ids {
            assert_eq!(r.state().objects[&id].zone, Zone::Graveyard);
        }
    }

    // CR 109.5 + CR 800.4a. P1 controls the borrowed Angel and gets its row.
    // P2's departure removes that object. Preserve surviving occurrence IDs,
    // or complete immediately if the last two points have only one destination.
    #[test]
    fn departing_owner_prunes_the_borrowed_creature_but_preserves_surviving_hits() {
        for count in [1, 2] {
            let mut s = board(3);
            let owned: Vec<_> = (0..count)
                .map(|_| card(&mut s, P1, "Serra Angel", Zone::Battlefield))
                .collect();
            let borrowed = card(&mut s, P2, "Serra Angel", Zone::Battlefield);
            let spell = card(&mut s, P0, "Homing Lightning", Zone::Hand);
            let [way] = shields(&mut s);
            let mut r = s.build();
            let angel = r.state_mut().objects.get_mut(&borrowed).unwrap();
            angel.base_controller = Some(P1);
            angel.controller = P1;
            r.cast(spell).target_object(owned[0]).commit();
            protect(&mut r, way, Player(P0), spell);
            paused(&mut r, spell, &owned, &[2]);
            let mut all = owned.clone();
            all.push(borrowed);
            original_rows(r.state(), Player(P0), spell, &all, 4);
            let survivors: Vec<_> = rows(r.state(), Player(P0))
                .iter()
                .filter(|row| row.recipient != Object(borrowed))
                .cloned()
                .collect();
            let result = r.act(GameAction::Concede { player_id: P2 }).unwrap();
            let (events, hit) = if count == 1 {
                (result.events, 2)
            } else {
                r = reload_redirect(&r);
                assert_eq!(rows(r.state(), Player(P0)), survivors);
                assert_eq!(budgets(r.state()), [2]);
                (allocate(&mut r, Player(P0), |_| 1), 3)
            };
            let mut expected = vec![(Player(P0), 2)];
            for id in owned {
                assert_eq!(damage_marked(&r, id), hit);
                expected.push((Object(id), hit));
            }
            settled(&r, &events, spell, &expected);
            assert_eq!(r.life(P0), 18);
        }
    }

    // CR 616.1 + CR 614.9. Neither a matching ordinal nor matching displayed
    // rows authorize applying a different definition or a different host.
    #[test]
    fn restored_damage_choices_require_the_exact_definition_host_and_members() {
        use engine::types::ability::DamageDecision;

        let mut s = board(3);
        let ids = angels(&mut s);
        let (mut r, spell) = two_shields(s, ids[0], Player(P2));
        paused(&mut r, spell, &ids, &[2, 2]);
        let index = redirect(r.state(), Player(P0));
        order(&mut r, index);
        let saved_allocator = |runner: &GameRunner| {
            let snapshot = PersistedGameState::capture(runner.state().clone());
            serde_json::to_value(snapshot).unwrap()["state"]["resolution_frames"]
                ["last_damage_batch_id"]
                .clone()
        };
        let allocator_before_restore = saved_allocator(&r);
        assert!(allocator_before_restore.is_number());
        let r = reload_redirect(&r);
        assert_eq!(saved_allocator(&r), allocator_before_restore);
        let action = division(r.state(), Player(P0), |_| 1);
        let reply = issued(r.state(), P1, &action);
        let mut swapped = reload_redirect(&r);
        swapped.state_mut().pending_damage_replacements.swap(0, 1);
        reject(&mut swapped, P1, reply);
        assert!(PersistedGameState::capture(swapped.state().clone())
            .into_game_state()
            .is_err());

        let mut duplicate = r.state().clone();
        let frame = duplicate.active_ability_continuation_frame_mut().unwrap();
        let parked = frame
            .pending
            .chain
            .context
            .parked_damage_batch
            .as_mut()
            .unwrap();
        let first = parked.deferred[0].occurrence.as_ref().unwrap().id;
        parked.deferred[1].occurrence.as_mut().unwrap().id = first;
        assert!(PersistedGameState::capture(duplicate)
            .into_game_state()
            .is_err());

        let (r, _, [a, b]) = competing("Shielded Passage", 2);
        let first = local(r.state(), a);
        let second = local(r.state(), b);
        let mut state = r.state().clone();
        let frame = state.active_ability_continuation_frame_mut().unwrap();
        let parked = frame
            .pending
            .chain
            .context
            .parked_damage_batch
            .as_mut()
            .unwrap();
        let Some(DamageDecision::Order { options, .. }) =
            parked.redirect.as_mut().unwrap().decision.as_mut()
        else {
            panic!("expected parked operations");
        };
        let second_host = options[second].host.unwrap();
        assert_ne!(options[first].host.unwrap(), second_host);
        options[first].host = Some(second_host);
        assert!(PersistedGameState::capture(state)
            .into_game_state()
            .is_err());
    }

    // CR 616.1f + CR 614.9. An ordinary parked order from before occurrence
    // tracking has a real proposed event and no consult or incarnation fields.
    // Only the outstanding leg remains eligible when that save resumes.
    #[test]
    fn legacy_local_order_without_occurrence_fields_resumes_once() {
        let (mut r, lightning, [a, b]) = competing("Shielded Passage", 2);
        let index = local(r.state(), b);
        order(&mut r, index);
        assert!(r.state().pending_replacement.is_some());
        let state = r.state_mut();
        let frame = state.active_ability_continuation_frame_mut().unwrap();
        let parked = frame
            .pending
            .chain
            .context
            .parked_damage_batch
            .as_mut()
            .unwrap();
        parked.redirect = None;
        for leg in &mut parked.deferred {
            leg.occurrence = None;
        }
        for shield in &mut state.pending_damage_replacements {
            shield.chosen_damage_source = None;
            shield.redirect_destination = None;
        }
        let mut live = reload_redirect(&r);
        let WaitingFor::ReplacementChoice {
            player: P1,
            kind: ReplacementChoiceKind::Order,
            candidates,
            ..
        } = &live.state().waiting_for
        else {
            panic!("restore must retain the local order");
        };
        let index = candidates.iter().position(|c| c.source_id != a).unwrap();
        let events = order(&mut live, index);
        settled(&live, &events, lightning, &[(Player(P0), 2)]);
        assert_eq!(live.life(P0), 18);
        assert_eq!([a, b].map(|id| damage_marked(&live, id)), [0, 0]);
    }

    fn combat_board(players: u8) -> GameScenario {
        let mut s = GameScenario::new_n_player(players, 42);
        s.at_phase(Phase::End);
        for seat in 0..players {
            s.with_library_top(PlayerId(seat), &["Plains"; 4]);
        }
        s
    }

    // CR 702.25a + CR 510.2 + CR 614.9 + CR 702.2b: both blockers deal one
    // point at once. Only redirecting the deathtouch point saves the attacker.
    #[test]
    fn crusader_chooses_which_blocker_deals_damage_to_a_shielded_nighthawk() {
        let mut s = combat_board(2);
        let crusader = card(&mut s, P1, "Zhalfirin Crusader", Zone::Battlefield);
        let hawk = card(&mut s, P0, "Vampire Nighthawk", Zone::Battlefield);
        let cat = card(&mut s, P0, "Ajani's Sunstriker", Zone::Battlefield);
        let hands = card(&mut s, P0, "Mending Hands", Zone::Hand);
        s.add_basic_land(P0, engine::types::mana::ManaColor::White);
        let plains = [(); 2].map(|()| s.add_basic_land(P1, engine::types::mana::ManaColor::White));
        let mut r = declare_attacks(s, [crusader]);
        bind(&mut r);
        r.pass_both_players();
        r.declare_blockers(&[(hawk, crusader), (cat, crusader)])
            .unwrap();
        r.advance_until_stack_empty();
        for blocker in [hawk, cat] {
            assert_eq!(r.state().objects[&blocker].power(Reader::Outside), Some(1));
        }
        passage(&mut r, P0, hands, hawk);
        for land in plains {
            r.activate(land, 0).resolve();
        }
        let activation = r.activate(crusader, 0).target_object(hawk).resolve();
        assert_eq!(
            activation.final_waiting_for(),
            &WaitingFor::Priority { player: P1 }
        );
        r.pass_both_players();
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::AssignCombatDamage { player: P1, attacker_id, total_damage: 2, .. }
                    if attacker_id == crusader
            ),
            "expected Crusader assignment, got {:?}",
            r.state().waiting_for
        );
        r.act(GameAction::AssignCombatDamage {
            mode: Default::default(),
            assignments: vec![(hawk, 2), (cat, 0)],
            trample_damage: 0,
            controller_damage: 0,
        })
        .unwrap();
        for (redirect, remaining, zone) in
            [(hawk, cat, Zone::Battlefield), (cat, hawk, Zone::Graveyard)]
        {
            let index = operation(r.state(), |damage| {
                damage.destination == Some(Object(hawk))
                    && matches!(damage.rows.as_slice(), [row] if row.source == Some(redirect)
                        && row.recipient == Object(crusader) && row.incoming == 1)
            });
            let mut branch = reload_redirect(&r);
            let events = order(&mut branch, index);
            assert!(events.iter().any(|event| matches!(event,
                GameEvent::DamageDealt { source_id, target: Object(id), amount: 1, .. }
                if *source_id == remaining && *id == crusader)));
            assert_eq!(branch.state().objects[&crusader].zone, zone);
            assert_eq!(damage_marked(&branch, hawk), 0);
            assert_eq!(branch.life(P0), 21);
            assert!(branch.state().combat.as_ref().unwrap().regular_damage_done);
            assert!(branch.state().stack.is_empty());
            assert!(matches!(
                branch.state().waiting_for,
                WaitingFor::Priority { player: P1 }
            ));
        }
    }

    fn trample_board(players: u8, blocker: &str) -> (GameScenario, ObjectId, ObjectId, ObjectId) {
        let mut s = combat_board(players);
        let attacker = card(&mut s, P1, "Colossal Dreadmaw", Zone::Battlefield);
        let blocker = card(&mut s, P0, blocker, Zone::Battlefield);
        let way = card(&mut s, P0, "Harm's Way", Zone::Hand);
        s.add_basic_land(P0, engine::types::mana::ManaColor::White);
        (s, attacker, blocker, way)
    }

    // CR 508.2 + CR 509.2. Leave the post-block priority window open for shields.
    fn block(s: GameScenario, attacker: ObjectId, blocker: ObjectId) -> GameRunner {
        block_one(s, [attacker], attacker, blocker)
    }

    // CR 509.1a. Choose the blocked attacker independently of declaration order.
    fn block_one<const N: usize>(
        s: GameScenario,
        attackers: [ObjectId; N],
        blocked: ObjectId,
        blocker: ObjectId,
    ) -> GameRunner {
        declare_blocks(s, attackers, &[(blocker, blocked)])
    }

    // CR 101.1 + CR 509.1a. Palace Guard declares both blocks together.
    fn declare_blocks<const N: usize>(
        s: GameScenario,
        attackers: [ObjectId; N],
        blocks: &[(ObjectId, ObjectId)],
    ) -> GameRunner {
        let mut r = declare_attacks(s, attackers);
        finish_blocks(&mut r, blocks);
        r
    }

    // CR 508.1 + CR 508.2: Leave priority open after P1 attacks P0.
    fn declare_attacks<const N: usize>(s: GameScenario, attackers: [ObjectId; N]) -> GameRunner {
        let mut r = s.build();
        r.advance_to_phase(Phase::PreCombatMain);
        assert_eq!(r.state().active_player, P1);
        r.advance_to_combat();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::DeclareAttackers { player: P1, .. }
        ));
        r.declare_attackers(&attackers.map(|id| (id, AttackTarget::Player(P0))))
            .unwrap();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
        r
    }

    // CR 117.4 + CR 509.1a + CR 509.2: Pass into blocks and return priority to P1.
    fn finish_blocks(r: &mut GameRunner, blocks: &[(ObjectId, ObjectId)]) {
        for _ in 0..r.state().players.len() {
            r.act(GameAction::PassPriority).unwrap();
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::DeclareBlockers { player: P0, .. }
        ));
        r.declare_blockers(blocks).unwrap();
        let combat = r.state().combat.as_ref().unwrap();
        for &(blocker, attacker) in blocks {
            assert!(combat.blocker_assignments[&attacker].contains(&blocker));
        }
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
    }

    // CR 601.2c + CR 608.2b + CR 609.7a + CR 400.7. Bind the cast destination
    // and the source incarnation before the combat damage step begins.
    fn combat_shield(r: &mut GameRunner, way: ObjectId, destination: TargetRef, source: ObjectId) {
        assert_eq!(r.state().phase, Phase::DeclareBlockers);
        protect_as(r, P0, way, destination.clone(), source);
        assert!(r.state().stack.is_empty());
        assert_unspent_redirect(r.state(), destination, source);
    }

    fn assert_unspent_redirect(state: &GameState, destination: TargetRef, source: ObjectId) {
        assert_redirect_remaining(state, destination, source, 2);
    }

    fn assert_redirect_remaining(
        state: &GameState,
        destination: TargetRef,
        source: ObjectId,
        remaining: u32,
    ) {
        let target = match destination {
            Player(id) => TargetFilter::SpecificPlayer { id },
            Object(id) => TargetFilter::SpecificObject { id },
        };
        assert!(state.pending_damage_replacements.iter().any(|def| {
            !def.is_consumed
                && def.source_controller == Some(P0)
                && def.redirect_target.as_ref() == Some(&target)
                && def.chosen_damage_source.is_some_and(|pin| {
                    pin.object_id == source && pin.incarnation == state.objects[&source].incarnation
                })
                && matches!(
                    def.shield_kind,
                    ShieldKind::Redirection {
                        amount: PreventionAmount::Next(n),
                        ..
                    } if n == remaining
                )
        }));
    }

    // CR 510.1a + CR 702.19b. Prior assignments count toward lethal, prevention does not.
    fn assign(
        r: &mut GameRunner,
        attacker: ObjectId,
        blocker: ObjectId,
        lethal: u32,
        trample: u32,
    ) -> Vec<GameEvent> {
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
        for _ in 0..r.state().players.len() {
            r.act(GameAction::PassPriority).unwrap();
        }
        let WaitingFor::AssignCombatDamage {
            player: P1,
            attacker_id,
            total_damage: 6,
            blockers,
            trample: Some(_),
            defending_player: P0,
            ..
        } = &r.state().waiting_for
        else {
            panic!("missing Dreadmaw assignment: {:?}", r.state().waiting_for);
        };
        assert_eq!(*attacker_id, attacker);
        assert_eq!(blockers.len(), 1);
        assert_eq!(blockers[0].blocker_id, blocker);
        assert_eq!(blockers[0].lethal_minimum, lethal);
        r.act(GameAction::AssignCombatDamage {
            mode: Default::default(),
            assignments: vec![(blocker, 6 - trample)],
            trample_damage: trample,
            controller_damage: 0,
        })
        .unwrap()
        .events
    }

    // CR 510.2 + CR 120.4b. Even the blocker's return damage must wait.
    fn combat_pause(
        r: &mut GameRunner,
        events: &[GameEvent],
        bodies: &[ObjectId],
        remaining: &[u32],
    ) {
        assert!(!events.iter().any(|e| matches!(
            e,
            GameEvent::DamageDealt { .. }
                | GameEvent::CombatDamageDealtToPlayer { .. }
                | GameEvent::DamagePrevented { .. }
        )));
        let prompt = r.state().waiting_for.clone();
        *r = reload_redirect(r);
        let state = r.state();
        assert_eq!(state.waiting_for, prompt);
        assert_eq!(state.phase, Phase::CombatDamage);
        assert!(!state.combat.as_ref().unwrap().regular_damage_done);
        assert!(state.stack.is_empty() && state.resolution_stack.is_empty());
        assert_eq!(budgets(state), remaining);
        assert!(state.players.iter().all(|p| p.life == 20));
        for id in bodies {
            assert_eq!(state.objects[id].zone, Zone::Battlefield);
            assert_eq!(damage_marked(r, *id), 0);
        }
        let batch = state
            .pending_combat_lifelink
            .as_ref()
            .expect("combat owner");
        assert!(batch.phase_c_remnant.is_none());
        let pass = batch.replacement.as_ref().expect("parked Phase B");
        assert_eq!(pass.entries.len(), pass.resolved.len());
        let local = matches!(
            prompt,
            WaitingFor::ReplacementChoice {
                kind: ReplacementChoiceKind::Order,
                ..
            }
        );
        assert_eq!(state.pending_replacement.is_some(), local);
        assert_eq!(pass.redirect.as_ref().unwrap().decision.is_some(), !local);
    }

    fn trample_rows(
        rows: &[DamageRow],
        attacker: ObjectId,
        blocker: ObjectId,
        [blocked, excess]: [u32; 2],
    ) {
        assert_eq!(rows.len(), 2);
        assert_ne!(rows[0].occurrence, rows[1].occurrence);
        for (recipient, amount) in [(Object(blocker), blocked), (Player(P0), excess)] {
            let row = rows.iter().find(|row| row.recipient == recipient).unwrap();
            assert_eq!(row.source, Some(attacker));
            assert_eq!(row.origin, recipient);
            assert!(row.via.is_empty());
            assert_eq!((row.incoming, row.max), (amount, amount.min(2)));
        }
    }

    fn trample_split(
        r: &GameRunner,
        attacker: ObjectId,
        blocker: ObjectId,
        incoming: [u32; 2],
        to: TargetRef,
        from_blocker: u32,
    ) -> GameAction {
        assert!(r.state().pending_replacement.is_none());
        trample_rows(
            rows_for(r.state(), P0, to.clone()),
            attacker,
            blocker,
            incoming,
        );
        division_for(r.state(), P0, to, |row| {
            if row.recipient == Object(blocker) {
                from_blocker
            } else {
                2 - from_blocker
            }
        })
    }

    fn trample_wait(players: u8, to: TargetRef) -> (GameRunner, ObjectId, ObjectId) {
        let (s, attacker, bear, way) = trample_board(players, "Grizzly Bears");
        let mut r = block(s, attacker, bear);
        combat_shield(&mut r, way, to.clone(), attacker);
        let events = assign(&mut r, attacker, bear, 2, 4);
        trample_rows(rows_for(r.state(), P0, to), attacker, bear, [2, 4]);
        bind(&mut r);
        combat_pause(&mut r, &events, &[attacker, bear], &[2]);
        (r, attacker, bear)
    }

    // CR 510.1d + CR 510.2 + CR 614.7a. Every positive hit occurs once,
    // including the return hit when the blocker takes lethal damage.
    fn combat_hits(
        events: &[GameEvent],
        expected: &[(ObjectId, TargetRef, u32)],
        prevention: impl IntoIterator<Item = (TargetRef, u32)>,
    ) {
        let mut hits = Vec::new();
        let mut totals = Vec::new();
        let mut players = std::collections::HashSet::new();
        let mut prevented = Vec::new();
        for event in events {
            match event {
                GameEvent::DamageDealt {
                    source_id,
                    target,
                    amount,
                    is_combat,
                    ..
                } => {
                    assert!(*is_combat && *amount > 0);
                    hits.push((*source_id, target.clone(), *amount));
                }
                GameEvent::CombatDamageDealtToPlayer {
                    player_id,
                    source_amounts,
                    total_damage,
                    ..
                } => {
                    assert!(players.insert(*player_id), "one combat total per player");
                    assert!(!source_amounts.is_empty());
                    assert_eq!(
                        source_amounts.iter().map(|(_, n)| *n).sum::<u32>(),
                        *total_damage
                    );
                    totals.extend(
                        source_amounts
                            .iter()
                            .map(|&(source, amount)| (source, Player(*player_id), amount)),
                    );
                }
                GameEvent::DamagePrevented { target, amount, .. } => {
                    prevented.push((target.clone(), *amount))
                }
                _ => {}
            }
        }
        let mut expected: Vec<_> = expected.iter().filter(|hit| hit.2 > 0).cloned().collect();
        expected.sort_unstable();
        hits.sort_unstable();
        assert_eq!(hits, expected);
        expected.retain(|(_, target, _)| matches!(target, Player(_)));
        totals.sort_unstable();
        assert_eq!(totals, expected);
        let mut expected_prevention: Vec<_> = prevention.into_iter().collect();
        expected_prevention.sort_unstable();
        prevented.sort_unstable();
        assert_eq!(prevented, expected_prevention);
    }

    // CR 510.3 + CR 120.3a + CR 120.3e + CR 704.5g.
    fn combat_done(
        r: &GameRunner,
        attacker: ObjectId,
        blocker: ObjectId,
        lives: [i32; 2],
        marks: Option<u32>,
        returned: u32,
    ) {
        let state = r.state();
        assert_eq!(state.phase, Phase::CombatDamage);
        assert!(state.combat.as_ref().unwrap().regular_damage_done);
        assert!(state.pending_combat_lifelink.is_none());
        assert!(state.pending_replacement.is_none());
        assert!(state.stack.is_empty() && state.resolution_stack.is_empty());
        assert!(matches!(
            state.waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
        assert_eq!([r.life(P0), r.life(P1)], lives);
        assert_eq!(state.objects[&attacker].zone, Zone::Battlefield);
        assert_eq!(damage_marked(r, attacker), returned);
        match marks {
            None => assert_eq!(state.objects[&blocker].zone, Zone::Graveyard),
            Some(n) => {
                assert_eq!(state.objects[&blocker].zone, Zone::Battlefield);
                assert_eq!(damage_marked(r, blocker), n);
            }
        }
    }

    #[test]
    fn daughter_of_autumn_redirects_do_not_follow_her_through_cloudshift() {
        let mut s = combat_board(2);
        let mastodon = card(&mut s, P1, "Siege Mastodon", Zone::Battlefield);
        let daughter = daughter_of_autumn(&mut s, P0);
        // Keep both target choices explicit by providing a second legal option.
        card(&mut s, P0, "Serra Angel", Zone::Battlefield);
        let cloudshift = card(&mut s, P0, "Cloudshift", Zone::Hand);
        for _ in 0..3 {
            s.add_basic_land(P0, engine::types::mana::ManaColor::White);
        }
        let mut r = declare_attacks(s, [mastodon]);
        pass_to_redirect_seat(&mut r, P0);
        let original = ObjectIncarnationRef::of(daughter, r.state().objects[&daughter].incarnation);

        // CR 117.3c + CR 405.2: P0 retains priority to put Cloudshift between
        // two activations of the same Daughter, both targeting Mastodon.
        announce_activation(&mut r, daughter, mastodon);
        assert_eq!(r.state().stack.len(), 1);
        let first = r.state().stack[0].id;
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        r.cast(cloudshift).target_object(daughter).commit();
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ));
        announce_activation(&mut r, daughter, mastodon);
        let stack = &r.state().stack;
        assert_eq!(stack.len(), 3);
        assert_eq!(stack[1].source_id, cloudshift);
        for entry in [&stack[0], &stack[2]] {
            let StackEntryKind::ActivatedAbility { ability, .. } = &entry.kind else {
                panic!("expected Daughter's activation");
            };
            assert_eq!(entry.source_id, daughter);
            assert_eq!(ability.source_incarnation, Some(original.incarnation));
            assert_eq!(ability.targets, [Object(mastodon)]);
        }

        // CR 117.4 + CR 201.5: The top activation binds the original Daughter.
        resolve_top(&mut r);
        assert_eq!(r.state().stack.len(), 2);
        assert_eq!(r.state().stack[1].source_id, cloudshift);
        let shields = &r.state().objects[&mastodon].replacement_definitions;
        assert_eq!(shields.len(), 1);
        assert_eq!(shields[0].redirect_destination, Some(original));

        // CR 400.7 + CR 113.7a: Cloudshift returns a new permanent while
        // the first activation remains on the stack with its original source.
        resolve_top(&mut r);
        assert_eq!(r.state().objects[&cloudshift].zone, Zone::Graveyard);
        let returned = &r.state().objects[&daughter];
        assert_eq!(returned.zone, Zone::Battlefield);
        assert_eq!(returned.controller, P0);
        assert_ne!(returned.incarnation, original.incarnation);
        assert_eq!(r.state().stack.len(), 1);
        assert_eq!(r.state().stack[0].id, first);
        assert_eq!(
            r.state().stack[0].ability().unwrap().source_ref(r.state()),
            Some(original)
        );
        resolve_top(&mut r);
        assert!(r.state().stack.is_empty());
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
        let shields = &r.state().objects[&mastodon].replacement_definitions;
        assert_eq!(shields.len(), 2);
        for shield in shields.as_slice() {
            assert_eq!(shield.redirect_destination, Some(original));
        }

        // CR 509.1a + CR 614.9 + CR 510.2: The returned Daughter can block,
        // but neither redirect can send her the damage she deals to Mastodon.
        finish_blocks(&mut r, &[(daughter, mastodon)]);
        let mut events = r.act(GameAction::PassPriority).unwrap().events;
        events.extend(r.act(GameAction::PassPriority).unwrap().events);
        combat_done(&r, mastodon, daughter, [20, 20], Some(3), 2);
        combat_hits(
            &events,
            &[
                (mastodon, Object(daughter), 3),
                (daughter, Object(mastodon), 2),
            ],
            None,
        );
    }

    // CR 510.2 + CR 614.9. Harm's Way ruling 5 leaves all three splits to P0.
    #[test]
    fn combat_trample_offers_all_three_splits_before_delivery() {
        let (r, attacker, bear) = trample_wait(2, Player(P1));
        let ai = AiDecisionContract::issue(r.state(), P0);
        for (share, life, marks) in [(0, 18, None), (1, 17, Some(1)), (2, 16, Some(0))] {
            let mut branch = reload_redirect(&r);
            let action = trample_split(&branch, attacker, bear, [2, 4], Player(P1), share);
            assert!(ai.contains_action(r.state(), &action));
            let events = answer_as(&mut branch, P0, action);
            combat_hits(
                &events,
                &[
                    (attacker, Object(bear), 2 - share),
                    (attacker, Player(P0), 2 + share),
                    (attacker, Player(P1), 2),
                    (bear, Object(attacker), 2),
                ],
                None,
            );
            assert!(budgets(branch.state()).is_empty());
            combat_done(&branch, attacker, bear, [life, 18], marks, 2);
        }
    }

    // CR 109.5 + CR 609.7a + CR 614.7a. One protected hit has a forced
    // allocation. Naming the blocker instead protects none of these hits.
    #[test]
    fn combat_trample_automatic_and_ineligible_shields() {
        let (s, attacker, bear, way) = trample_board(2, "Grizzly Bears");
        let r = block(s, attacker, bear);
        for (dealer, trample, redirected, lives) in
            [(attacker, 0, 2, [20, 18]), (bear, 4, 0, [16, 20])]
        {
            let mut branch = reload_redirect(&r);
            combat_shield(&mut branch, way, Player(P1), dealer);
            let events = assign(&mut branch, attacker, bear, 2, trample);
            combat_hits(
                &events,
                &[
                    (attacker, Object(bear), 6 - trample - redirected),
                    (attacker, Player(P0), trample),
                    (attacker, Player(P1), redirected),
                    (bear, Object(attacker), 2),
                ],
                None,
            );
            if dealer == bear {
                assert_eq!(budgets(branch.state()), [2]);
            } else {
                assert!(budgets(branch.state()).is_empty());
            }
            combat_done(&branch, attacker, bear, lives, None, 2);
        }
    }

    // CR 602.2b + CR 616.1f + CR 616.2. The first local operation creates
    // two eligible portions even though only one hit was assigned by Dreadmaw.
    #[test]
    fn combat_nomads_split_before_allocation_including_legacy_order() {
        let (mut s, attacker, nomads, way) = trample_board(2, "Nomads en-Kor");
        let bear = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        let mut r = block(s, attacker, nomads);
        pass_to_redirect_seat(&mut r, P0);
        announce_activation(&mut r, nomads, bear);
        assert_eq!(r.state().stack.len(), 1);
        resolve_top(&mut r);
        assert!(r.state().stack.is_empty());
        combat_shield(&mut r, way, Player(P1), attacker);
        let events = assign(&mut r, attacker, nomads, 1, 0);
        bind(&mut r);
        let bodies = [attacker, nomads, bear];
        combat_pause(&mut r, &events, &bodies, &[2]);
        let pin = r.state().objects[&attacker].incarnation;

        // A pre-allocation save omitted both the consult and all entry IDs.
        let mut legacy = reload_redirect(&r);
        let pass = legacy
            .state_mut()
            .pending_combat_lifelink
            .as_mut()
            .unwrap()
            .replacement
            .as_mut()
            .unwrap();
        assert!(pass.redirect.take().is_some());
        for entry in &mut pass.entries {
            entry.occurrence = None;
        }
        for mut live in [r, reload_redirect(&legacy)] {
            assert_redirect_damage_choice(&live, P0, attacker, pin, Object(nomads), 6);
            let WaitingFor::ReplacementChoice {
                kind: ReplacementChoiceKind::Order,
                candidates,
                ..
            } = &live.state().waiting_for
            else {
                panic!("expected an ordinary order for the only Dreadmaw hit");
            };
            let index = candidates
                .iter()
                .position(|c| c.source_id == nomads)
                .expect("Nomads redirect");
            let mut events = answer_as(&mut live, P0, GameAction::ChooseReplacement { index });
            combat_pause(&mut live, &events, &bodies, &[2]);
            let rows = rows_for(live.state(), P0, Player(P1));
            assert_eq!(rows.len(), 2);
            for (id, incoming, via) in [(nomads, 5, vec![]), (bear, 1, vec![nomads])] {
                let row = rows.iter().find(|row| row.recipient == Object(id)).unwrap();
                assert_eq!(row.origin, Object(nomads));
                assert_eq!(row.via, via);
                assert_eq!(row.source, Some(attacker));
                assert_eq!(row.incoming, incoming);
            }
            let split = division_for(live.state(), P0, Player(P1), |_| 1);
            events.extend(answer_as(&mut live, P0, split));
            combat_hits(
                &events,
                &[
                    (attacker, Object(nomads), 4),
                    (attacker, Player(P1), 2),
                    (nomads, Object(attacker), 1),
                ],
                None,
            );
            assert_eq!(live.state().objects[&bear].zone, Zone::Battlefield);
            assert_eq!(damage_marked(&live, bear), 0);
            assert!(budgets(live.state()).is_empty());
            combat_done(&live, attacker, nomads, [20, 18], None, 1);
        }
    }

    fn trample_operation(
        state: &GameState,
        attacker: ObjectId,
        blocker: ObjectId,
        incoming: [u32; 2],
        to: TargetRef,
    ) -> usize {
        operation_for(state, P0, |op| {
            if op.destination.as_ref() != Some(&to)
                || !op.rows.iter().any(|row| row.source == Some(attacker))
            {
                return false;
            }
            trample_rows(&op.rows, attacker, blocker, incoming);
            true
        })
    }

    // CR 702.19b + CR 510.2. Assign lethal to the 2/2 before redirecting.
    // CR 614.9 + CR 615.10. Jade's two points and the four excess points
    // reach P0 together, so the lone Cleric can prevent just one.
    #[test]
    fn combat_alchemist_offers_one_choice_for_jade_monolith_and_trample_damage() {
        let (mut s, attacker, bear, _) = trample_board(2, "Grizzly Bears");
        let jade = card(&mut s, P0, "Jade Monolith", Zone::Battlefield);
        let alchemist = card(&mut s, P0, "Battletide Alchemist", Zone::Battlefield);
        let mut r = block(s, attacker, bear);
        pass_to_redirect_seat(&mut r, P0);
        add_white_mana(&mut r);
        let activation = r.activate(jade, 0).target_object(bear).resolve();
        choose_source(&mut r, activation.final_waiting_for(), attacker);
        let events = assign(&mut r, attacker, bear, 2, 4);
        undelivered(&r, &events, [attacker, bear], &[]);
        assert_alchemist_prompt(&r, alchemist);
        bind(&mut r);
        for (index, damage, life, prevented) in
            [(0, 5, 15, Some((Player(P0), 1))), (1, 6, 14, None)]
        {
            let mut branch = reload_redirect(&r);
            assert_eq!(branch.state().waiting_for, r.state().waiting_for);
            let mut log = events.clone();
            log.extend(answer_as(
                &mut branch,
                P0,
                GameAction::ChooseReplacement { index },
            ));
            combat_hits(
                &log,
                &[(attacker, Player(P0), damage), (bear, Object(attacker), 2)],
                prevented,
            );
            combat_done(&branch, attacker, bear, [life, 20], Some(0), 2);
        }
    }

    // CR 702.19b + CR 510.2 + CR 614.9 + CR 615.10. Assign lethal before
    // prevention. The redirected excess joins the original four at Whiptail.
    #[test]
    fn combat_altisaur_prevents_original_and_redirected_trample_together() {
        let (mut s, attacker, blocker, way) = trample_board(2, "Grazing Whiptail");
        let host = card(&mut s, P0, "Temple Altisaur", Zone::Battlefield);
        let mut r = block(s, attacker, blocker);
        combat_shield(&mut r, way, Object(blocker), attacker);
        let mut events = assign(&mut r, attacker, blocker, 4, 2);
        bind(&mut r);
        let bodies = [attacker, blocker];
        combat_pause(&mut r, &events, &bodies, &[2]);
        let prevent = static_operation(r.state(), P0, host, blocker);
        portions(
            operation_rows(r.state(), prevent),
            attacker,
            &[(blocker, blocker, 4, 3)],
        );
        let index = trample_operation(r.state(), attacker, blocker, [4, 2], Object(blocker));
        choose_and_pause(&mut r, &mut events, &bodies, &[2], index);
        let split = trample_split(&r, attacker, blocker, [4, 2], Object(blocker), 0);
        events.extend(answer_as(&mut r, P0, split));
        combat_hits(
            &events,
            &[
                (attacker, Object(blocker), 1),
                (blocker, Object(attacker), 3),
            ],
            [(Object(blocker), 5)],
        );
        assert!(budgets(r.state()).is_empty());
        combat_done(&r, attacker, blocker, [20, 20], Some(1), 3);
    }

    // CR 510.2 + CR 614.5 + CR 614.9 + CR 615.10. Only the excess can
    // still double after the split. Both redirected points reach P1 together.
    #[test]
    fn combat_gisela_rounds_once_after_doubling_blocker_damage() {
        let (mut s, attacker, bear, way) = trample_board(2, "Grizzly Bears");
        let gisela = card(&mut s, P1, "Gisela, Blade of Goldnight", Zone::Battlefield);
        let mut r = block(s, attacker, bear);
        combat_shield(&mut r, way, Player(P1), attacker);
        let mut events = assign(&mut r, attacker, bear, 2, 4);
        bind(&mut r);
        let bodies = [attacker, bear];
        combat_pause(&mut r, &events, &bodies, &[2]);
        let double = static_operation(r.state(), P0, gisela, bear);
        portions(
            operation_rows(r.state(), double),
            attacker,
            &[(bear, bear, 2, 2)],
        );
        trample_operation(r.state(), attacker, bear, [2, 4], Player(P1));
        choose_and_pause(&mut r, &mut events, &bodies, &[2], double);
        let index = trample_operation(r.state(), attacker, bear, [4, 4], Player(P1));
        choose_and_pause(&mut r, &mut events, &bodies, &[2], index);
        let split = trample_split(&r, attacker, bear, [4, 4], Player(P1), 1);
        events.extend(answer_as(&mut r, P0, split));
        combat_hits(
            &events,
            &[
                (attacker, Object(bear), 3),
                (attacker, Player(P0), 6),
                (attacker, Player(P1), 1),
                (bear, Object(attacker), 1),
            ],
            [(Player(P1), 1), (Object(attacker), 1)],
        );
        assert!(budgets(r.state()).is_empty());
        combat_done(&r, attacker, bear, [14, 19], None, 1);
    }

    // CR 510.2 + CR 614.9 + CR 615.10. Gisela rounds the redirected damage
    // to P1 separately from the Bear's return damage to Dreadmaw.
    #[test]
    fn combat_gisela_rounds_converging_trample_damage_once() {
        let (mut s, attacker, bear, way) = trample_board(2, "Grizzly Bears");
        card(&mut s, P1, "Gisela, Blade of Goldnight", Zone::Battlefield);
        let mut r = block(s, attacker, bear);
        combat_shield(&mut r, way, Player(P1), attacker);
        let mut events = assign(&mut r, attacker, bear, 2, 4);
        bind(&mut r);
        combat_pause(&mut r, &events, &[attacker, bear], &[2]);
        let index = trample_operation(r.state(), attacker, bear, [2, 4], Player(P1));
        events.extend(answer_as(
            &mut r,
            P0,
            GameAction::ChooseReplacement { index },
        ));
        combat_pause(&mut r, &events, &[attacker, bear], &[2]);
        for (share, blocked, excess, life, marks) in [(1, 2, 6, 14, None), (2, 0, 8, 12, Some(0))] {
            let mut branch = reload_redirect(&r);
            let split = trample_split(&branch, attacker, bear, [2, 4], Player(P1), share);
            let mut delivered = events.clone();
            delivered.extend(answer_as(&mut branch, P0, split));
            combat_hits(
                &delivered,
                &[
                    (attacker, Object(bear), blocked),
                    (attacker, Player(P0), excess),
                    (attacker, Player(P1), 1),
                    (bear, Object(attacker), 1),
                ],
                [(Player(P1), 1), (Object(attacker), 1)],
            );
            assert!(budgets(branch.state()).is_empty());
            combat_done(&branch, attacker, bear, [life, 19], marks, 1);
        }
    }

    // CR 510.2 + CR 614.5 + CR 616.1f. After the first two shares converge,
    // the next shield still allocates against the two independent residuals.
    #[test]
    fn combat_second_shield_allocates_after_convergence_and_reload() {
        let (mut s, attacker, bear, first) = trample_board(3, "Grizzly Bears");
        let second = card(&mut s, P0, "Harm's Way", Zone::Hand);
        s.add_basic_land(P0, engine::types::mana::ManaColor::White);
        let mut r = block(s, attacker, bear);
        combat_shield(&mut r, first, Player(P1), attacker);
        combat_shield(&mut r, second, Player(P2), attacker);
        let mut events = assign(&mut r, attacker, bear, 2, 4);
        bind(&mut r);
        combat_pause(&mut r, &events, &[attacker, bear], &[2, 2]);
        let index = trample_operation(r.state(), attacker, bear, [2, 4], Player(P1));
        assert_ne!(
            index,
            trample_operation(r.state(), attacker, bear, [2, 4], Player(P2))
        );
        events.extend(answer_as(
            &mut r,
            P0,
            GameAction::ChooseReplacement { index },
        ));
        combat_pause(&mut r, &events, &[attacker, bear], &[2, 2]);
        let split = trample_split(&r, attacker, bear, [2, 4], Player(P1), 1);
        let stale = issued(r.state(), P0, &split);
        events.extend(answer_as(&mut r, P0, split));
        combat_pause(&mut r, &events, &[attacker, bear], &[2]);
        assert_unspent_redirect(r.state(), Player(P2), attacker);
        let pass = r
            .state()
            .pending_combat_lifelink
            .as_ref()
            .unwrap()
            .replacement
            .as_ref()
            .unwrap();
        // Three original assignments and just one new occurrence for both shares.
        assert_eq!(pass.entries.len(), 4);
        assert_eq!(pass.redirect.as_ref().unwrap().next_id, 4);
        let child = pass.entries.last().unwrap().occurrence.as_ref().unwrap();
        assert_eq!(child.id, 3);
        let split = trample_split(&r, attacker, bear, [1, 3], Player(P2), 1);
        let residuals = rows_for(r.state(), P0, Player(P2));
        assert_eq!(child.origin, residuals[0].origin);
        assert_eq!(child.additional_origins, [residuals[1].origin.clone()]);
        reject(&mut r, P0, stale);
        events.extend(answer_as(&mut r, P0, split));
        combat_hits(
            &events,
            &[
                (attacker, Player(P0), 2),
                (attacker, Player(P1), 2),
                (attacker, Player(P2), 2),
                (bear, Object(attacker), 2),
            ],
            None,
        );
        assert!(budgets(r.state()).is_empty());
        assert_eq!(r.life(P2), 18);
        combat_done(&r, attacker, bear, [18, 18], Some(0), 2);
    }

    fn competing_trample() -> (GameRunner, ObjectId, ObjectId) {
        let (mut s, attacker, bear, way) = trample_board(2, "Grizzly Bears");
        let spell = card(&mut s, P0, "Shielded Passage", Zone::Hand);
        s.add_basic_land(P0, engine::types::mana::ManaColor::White);
        let mut r = block(s, attacker, bear);
        passage(&mut r, P0, spell, bear);
        combat_shield(&mut r, way, Player(P1), attacker);
        let events = assign(&mut r, attacker, bear, 2, 4);
        bind(&mut r);
        combat_pause(&mut r, &events, &[attacker, bear], &[2]);
        (r, attacker, bear)
    }

    // CR 616.1e + CR 616.1f + CR 615.6. Passage first removes the
    // blocker from the pool. Redirect first leaves only one point to prevent.
    #[test]
    fn combat_passage_changes_the_available_trample_split() {
        let (r, attacker, bear) = competing_trample();
        let prevent = operation_for(r.state(), P0, |op| {
            op.destination.is_none()
                && matches!(op.rows.as_slice(), [row]
                if row.recipient == Object(bear) && row.source == Some(attacker) && row.incoming == 2)
        });
        let move_two = trample_operation(r.state(), attacker, bear, [2, 4], Player(P1));
        assert_ne!(prevent, move_two);
        for (index, prevented, excess, life) in [(prevent, 2, 2, 18), (move_two, 1, 3, 17)] {
            let mut live = reload_redirect(&r);
            let mut events = answer_as(&mut live, P0, GameAction::ChooseReplacement { index });
            if index == move_two {
                combat_pause(&mut live, &events, &[attacker, bear], &[2]);
                let split = trample_split(&live, attacker, bear, [2, 4], Player(P1), 1);
                events.extend(answer_as(&mut live, P0, split));
            }
            combat_hits(
                &events,
                &[
                    (attacker, Player(P0), excess),
                    (attacker, Player(P1), 2),
                    (bear, Object(attacker), 2),
                ],
                Some((Object(bear), prevented)),
            );
            assert!(budgets(live.state()).is_empty());
            combat_done(&live, attacker, bear, [life, 18], Some(0), 2);
        }
    }

    // CR 510.2 + CR 615.7. Check both live choices before selecting a point.
    fn prevention_options(
        state: &GameState,
        recipient: TargetRef,
        sources: [ObjectId; 2],
        incoming: [u32; 2],
    ) -> [usize; 2] {
        let options = sources.map(|source| {
            operation_for(state, P0, |op| {
                op.destination.is_none()
                    && matches!(op.rows.as_slice(), [row]
                    if row.source == Some(source) && row.recipient == recipient)
            })
        });
        let WaitingFor::ReplacementChoice { candidates, .. } = &state.waiting_for else {
            unreachable!()
        };
        let [first, second] = options.map(|i| &candidates[i].damage.as_ref().unwrap().rows[0]);
        assert_ne!(first.occurrence, second.occurrence);
        for (row, amount) in [first, second].into_iter().zip(incoming) {
            assert_eq!((row.incoming, row.max), (amount, 1));
            assert_eq!(row.origin, recipient);
            assert!(row.via.is_empty());
        }
        options
    }

    fn hands_remaining(state: &GameState, remaining: u32) {
        let mut shields =
            state
                .pending_damage_replacements
                .iter()
                .filter_map(|def| match def.shield_kind {
                    ShieldKind::Prevention {
                        amount: PreventionAmount::Next(n),
                    } if !def.is_consumed => {
                        assert_eq!(def.source_controller, Some(P0));
                        assert_eq!(
                            def.damage_target_filter,
                            Some(DamageTargetFilter::Player {
                                player: DamageTargetPlayerScope::Specific(P0),
                            })
                        );
                        Some(n)
                    }
                    _ => None,
                });
        assert_eq!(shields.next(), (remaining > 0).then_some(remaining));
        assert_eq!(shields.next(), None);
    }

    // CR 615.12 + CR 614.9: Leyline leaves Mending Hands intact while
    // Harm's Way can still redirect one point each from the blocker and P0.
    #[test]
    fn combat_leyline_preserves_mending_hands_and_allows_trample_redirect_split() {
        let (mut s, attacker, bear, way) = trample_board(2, "Grizzly Bears");
        card(&mut s, P1, "Leyline of Punishment", Zone::Battlefield);
        let hands = card(&mut s, P0, "Mending Hands", Zone::Hand);
        s.add_basic_land(P0, engine::types::mana::ManaColor::White);
        let mut r = block(s, attacker, bear);
        pass_to_redirect_seat(&mut r, P0);
        r.cast(hands).target_player(P0).commit();
        resolve_top(&mut r);
        hands_remaining(r.state(), 4);
        combat_shield(&mut r, way, Player(P1), attacker);

        let mut events = assign(&mut r, attacker, bear, 2, 4);
        bind(&mut r);
        combat_pause(&mut r, &events, &[attacker, bear], &[2]);
        let split = trample_split(&r, attacker, bear, [2, 4], Player(P1), 1);
        events.extend(answer_as(&mut r, P0, split));
        combat_hits(
            &events,
            &[
                (attacker, Object(bear), 1),
                (attacker, Player(P0), 3),
                (attacker, Player(P1), 2),
                (bear, Object(attacker), 2),
            ],
            None,
        );
        hands_remaining(r.state(), 4);
        assert!(budgets(r.state()).is_empty());
        combat_done(&r, attacker, bear, [17, 18], Some(1), 2);
    }

    // CR 616.1f. Rediscovery must issue a fresh choice even for the same source.
    fn choose_and_pause(
        r: &mut GameRunner,
        events: &mut Vec<GameEvent>,
        bodies: &[ObjectId],
        remaining: &[u32],
        index: usize,
    ) {
        let action = GameAction::ChooseReplacement { index };
        let stale = issued(r.state(), P0, &action);
        events.extend(answer_as(r, P0, action));
        combat_pause(r, events, bodies, remaining);
        reject(r, P0, stale);
    }

    #[derive(Clone, Copy)]
    enum AttackOrder {
        DreadmawFirst,
        DreadmawLast,
    }
    use AttackOrder::{DreadmawFirst, DreadmawLast};

    impl AttackOrder {
        fn attackers(self, dreadmaw: ObjectId, other: ObjectId) -> [ObjectId; 2] {
            match self {
                DreadmawFirst => [dreadmaw, other],
                DreadmawLast => [other, dreadmaw],
            }
        }
    }

    #[derive(Clone, Copy)]
    enum RedirectSources {
        DreadmawOnly,
        Both,
    }

    // CR 510.2 + CR 101.4c + CR 615.7. Each attacker would deal four to P0.
    fn shared_prevention_duel(
        order: AttackOrder,
        ways: RedirectSources,
    ) -> (GameRunner, Vec<GameEvent>, [ObjectId; 3]) {
        let (mut s, dreadmaw, bear, first) = trample_board(2, "Grizzly Bears");
        let angel = card(&mut s, P1, "Serra Angel", Zone::Battlefield);
        let hands = card(&mut s, P0, "Mending Hands", Zone::Hand);
        let second = match ways {
            RedirectSources::Both => Some(card(&mut s, P0, "Harm's Way", Zone::Hand)),
            RedirectSources::DreadmawOnly => None,
        };
        for _ in 0..2 {
            s.add_basic_land(P0, engine::types::mana::ManaColor::White);
        }
        let attackers = order.attackers(dreadmaw, angel);
        let mut r = block_one(s, attackers, dreadmaw, bear);
        pass_to_redirect_seat(&mut r, P0);
        r.cast(hands).target_player(P0).commit();
        resolve_top(&mut r);
        assert_eq!(r.state().objects[&hands].zone, Zone::Graveyard);
        combat_shield(&mut r, first, Player(P1), dreadmaw);
        if let Some(second) = second {
            combat_shield(&mut r, second, Player(P1), angel);
        }

        let bodies = [dreadmaw, angel, bear];
        let events = assign(&mut r, dreadmaw, bear, 2, 4);
        bind(&mut r);
        combat_pause(
            &mut r,
            &events,
            &bodies,
            if second.is_some() { &[2, 2] } else { &[2] },
        );
        hands_remaining(r.state(), 4);
        prevention_options(r.state(), Player(P0), [dreadmaw, angel], [4, 4]);
        (r, events, bodies)
    }

    fn angel_redirect(state: &GameState, angel: ObjectId, incoming: u32) -> usize {
        operation_for(state, P0, |op| {
            op.destination == Some(Player(P1))
                && matches!(op.rows.as_slice(), [row]
                if row.source == Some(angel) && row.recipient == Player(P0) && row.incoming == incoming)
        })
    }

    fn hands_done(
        r: &GameRunner,
        events: &[GameEvent],
        [dreadmaw, angel, bear]: [ObjectId; 3],
        player_hit: (ObjectId, u32),
        angel_hit: u32,
        angel_remaining: u32,
    ) {
        hands_remaining(r.state(), 0);
        combat_hits(
            events,
            &[
                (dreadmaw, Object(bear), 1),
                (player_hit.0, Player(P0), player_hit.1),
                (dreadmaw, Player(P1), 2),
                (angel, Player(P1), angel_hit),
                (bear, Object(dreadmaw), 2),
            ],
            Some((Player(P0), 4)),
        );
        if angel_remaining == 0 {
            assert!(budgets(r.state()).is_empty());
        } else {
            assert_eq!(budgets(r.state()), [angel_remaining]);
            assert_redirect_remaining(r.state(), Player(P1), angel, angel_remaining);
        }
        let lives = if angel_hit == 0 { [17, 18] } else { [18, 17] };
        combat_done(r, dreadmaw, bear, lives, Some(1), 2);
    }

    // CR 615.7 + CR 616.1f. The last point can switch sources before either redirect.
    fn prevent_before_split(order: AttackOrder) {
        let (mut r, mut events, bodies) = shared_prevention_duel(order, RedirectSources::Both);
        let [dreadmaw, angel, bear] = bodies;
        for n in (2..=4).rev() {
            hands_remaining(r.state(), n);
            let [_, index] = prevention_options(r.state(), Player(P0), [dreadmaw, angel], [4, n]);
            choose_and_pause(&mut r, &mut events, &bodies, &[2, 2], index);
        }
        hands_remaining(r.state(), 1);
        let [prevent_dreadmaw, prevent_angel] =
            prevention_options(r.state(), Player(P0), [dreadmaw, angel], [4, 1]);
        for index in [prevent_angel, prevent_dreadmaw] {
            let mut live = reload_redirect(&r);
            let mut log = events.clone();
            choose_and_pause(&mut live, &mut log, &bodies, &[2, 2], index);
            hands_remaining(live.state(), 0);
            // CR 614.7a + CR 614.9. Only the surviving Angel point can redirect.
            let (excess, angel_hit) = if index == prevent_dreadmaw {
                let redirect = trample_operation(live.state(), dreadmaw, bear, [2, 3], Player(P1));
                assert_ne!(redirect, angel_redirect(live.state(), angel, 1));
                choose_and_pause(&mut live, &mut log, &bodies, &[2, 2], redirect);
                (3, 1)
            } else {
                (4, 0)
            };
            let split = trample_split(&live, dreadmaw, bear, [2, excess], Player(P1), 1);
            log.extend(answer_as(&mut live, P0, split));
            hands_done(
                &live,
                &log,
                bodies,
                (dreadmaw, excess - 1),
                angel_hit,
                2 - angel_hit,
            );
        }
    }

    #[test]
    fn combat_shared_prevention_can_cover_the_second_attacker_before_trample_allocation() {
        prevent_before_split(DreadmawFirst);
    }

    #[test]
    fn combat_shared_prevention_offers_trample_prevention_when_angel_attacks_first() {
        prevent_before_split(DreadmawLast);
    }

    // CR 614.9 + CR 615.7 + CR 616.1f. The residual three still compete with
    // Angel's four, including when the split consumed the last redirect.
    fn prevent_after_split(order: AttackOrder, ways: RedirectSources) {
        let (mut r, mut events, bodies) = shared_prevention_duel(order, ways);
        let [dreadmaw, angel, bear] = bodies;
        let (before, after): (&[u32], &[u32]) = match ways {
            RedirectSources::Both => (&[2, 2], &[2]),
            RedirectSources::DreadmawOnly => (&[2], &[]),
        };
        let redirect = trample_operation(r.state(), dreadmaw, bear, [2, 4], Player(P1));
        choose_and_pause(&mut r, &mut events, &bodies, before, redirect);
        hands_remaining(r.state(), 4);
        let split = trample_split(&r, dreadmaw, bear, [2, 4], Player(P1), 1);
        events.extend(answer_as(&mut r, P0, split));
        combat_pause(&mut r, &events, &bodies, after);
        if let RedirectSources::DreadmawOnly = ways {
            let mut live = reload_redirect(&r);
            let mut log = events.clone();
            for n in (1..=3).rev() {
                hands_remaining(live.state(), n + 1);
                let [index, _] =
                    prevention_options(live.state(), Player(P0), [dreadmaw, angel], [n, 4]);
                log.extend(answer_as(
                    &mut live,
                    P0,
                    GameAction::ChooseReplacement { index },
                ));
                if n > 1 {
                    combat_pause(&mut live, &log, &bodies, &[]);
                }
            }
            // CR 615.7. The last point has only Angel left to prevent.
            hands_done(&live, &log, bodies, (angel, 3), 0, 0);
        }
        for n in (1..=4).rev() {
            hands_remaining(r.state(), n);
            let [_, index] = prevention_options(r.state(), Player(P0), [dreadmaw, angel], [3, n]);
            if let RedirectSources::Both = ways {
                assert_ne!(index, angel_redirect(r.state(), angel, n));
            }
            events.extend(answer_as(
                &mut r,
                P0,
                GameAction::ChooseReplacement { index },
            ));
            if n > 1 {
                combat_pause(&mut r, &events, &bodies, after);
            }
        }
        hands_done(
            &r,
            &events,
            bodies,
            (dreadmaw, 3),
            0,
            after.first().copied().unwrap_or(0),
        );
    }

    #[test]
    fn combat_shared_prevention_rediscovered_after_trample_split() {
        for order in [DreadmawFirst, DreadmawLast] {
            prevent_after_split(order, RedirectSources::Both);
        }
    }

    #[test]
    fn combat_shared_prevention_survives_last_redirect_and_forces_only_the_tail() {
        for order in [DreadmawFirst, DreadmawLast] {
            prevent_after_split(order, RedirectSources::DreadmawOnly);
        }
    }

    // CR 400.7 + CR 608.2c + CR 615.5. Test of Faith binds the creature
    // at resolution. The same continuation must survive each partial debit.
    fn faith_shield(r: &GameRunner, guard: ObjectId, remaining: u32) -> ReplacementContinuationId {
        let state = r.state();
        let host = &state.objects[&guard];
        let [shield] = host.replacement_definitions.as_slice() else {
            panic!("one Test of Faith shield on Palace Guard");
        };
        assert!(!shield.is_consumed);
        assert_eq!(shield.valid_card, Some(TargetFilter::SelfRef));
        assert_eq!(shield.target_recipient_incarnation, Some(host.incarnation));
        assert!(matches!(shield.shield_kind, ShieldKind::Prevention {
            amount: PreventionAmount::Next(n)
        } if n == remaining));
        let handle = shield.runtime_execute.expect("resolved counter rider");
        let rider = state.replacement_continuation(handle).unwrap();
        assert_eq!(rider.controller, P0);
        assert_eq!(rider.targets, [Object(guard)]);
        assert_eq!(
            rider.target_incarnations,
            [ObjectIncarnationRef::of(guard, host.incarnation)]
        );
        assert!(!host
            .counters(Reader::Outside)
            .contains_key(&CounterType::Plus1Plus1));
        handle
    }

    fn faith_tally(r: &GameRunner, guard: ObjectId, handle: ReplacementContinuationId, spent: u32) {
        assert_eq!(faith_shield(r, guard, 3 - spent), handle);
        let tally = &r
            .state()
            .pending_combat_lifelink
            .as_ref()
            .unwrap()
            .prevention_tally;
        if spent == 0 {
            assert!(tally.is_empty());
            return;
        }
        let [entry] = tally.as_slice() else {
            panic!("one aggregate prevention entry for Guard");
        };
        assert_eq!(entry.recipient, Object(guard));
        assert_eq!(entry.amount, i32::try_from(spent).unwrap());
        assert_eq!(entry.runtime_execute, Some(handle));
        if spent == 1 {
            let mut legacy = serde_json::to_value(entry).unwrap();
            legacy
                .as_object_mut()
                .unwrap()
                .remove("runtime_execute")
                .unwrap();
            let decoded: PreventedDamageEntry = serde_json::from_value(legacy).unwrap();
            assert_eq!(
                decoded,
                PreventedDamageEntry {
                    runtime_execute: None,
                    ..entry.clone()
                }
            );
            let mut broken = r.state().clone();
            broken
                .pending_combat_lifelink
                .as_mut()
                .unwrap()
                .prevention_tally[0]
                .runtime_execute = Some(ReplacementContinuationId(u64::MAX));
            let encoded = serde_json::to_value(PersistedGameState::capture(broken)).unwrap();
            let error = serde_json::from_value::<PersistedGameState>(encoded)
                .expect_err("dangling tally handle must fail at decode");
            assert!(
                error.to_string().contains("names replacement continuation"),
                "{error}"
            );
        }
    }

    // CR 510.1d + CR 510.2 + CR 615.5 + CR 615.7. Guard returns its
    // original one power. The rider counts both sources together, even
    // when Dreadmaw runs out and the last prevention point is forced.
    fn shared_faith_duel(order: AttackOrder) {
        let (mut s, dreadmaw, guard, way) = trample_board(2, "Palace Guard");
        let baloth = card(&mut s, P1, "Rumbling Baloth", Zone::Battlefield);
        let faith = card(&mut s, P0, "Test of Faith", Zone::Hand);
        for _ in 0..2 {
            s.add_basic_land(P0, engine::types::mana::ManaColor::White);
        }
        let attackers = order.attackers(dreadmaw, baloth);
        let mut r = declare_blocks(s, attackers, &attackers.map(|id| (guard, id)));
        let combat = r.state().combat.as_ref().unwrap();
        let blocked = &combat.blocker_to_attacker[&guard];
        assert_eq!(blocked.len(), 2);
        let returned_to = blocked[0];
        passage(&mut r, P0, faith, guard);
        let handle = faith_shield(&r, guard, 3);
        combat_shield(&mut r, way, Player(P1), dreadmaw);
        // CR 702.19b. Baloth can already have assigned lethal. Assign
        // four to Guard and two to P0 in either order.
        let minimum = if attackers[0] == baloth { 0 } else { 4 };
        let bodies = [dreadmaw, baloth, guard];
        let sources = [dreadmaw, baloth];
        let mut events = assign(&mut r, dreadmaw, guard, minimum, 2);
        bind(&mut r);
        combat_pause(&mut r, &events, &bodies, &[2]);
        faith_tally(&r, guard, handle, 0);
        prevention_options(r.state(), Object(guard), sources, [4, 4]);
        let index = trample_operation(r.state(), dreadmaw, guard, [4, 2], Player(P1));
        choose_and_pause(&mut r, &mut events, &bodies, &[2], index);
        faith_tally(&r, guard, handle, 0);

        for from_guard in [1, 2] {
            let mut live = reload_redirect(&r);
            let mut log = events.clone();
            let split = trample_split(&live, dreadmaw, guard, [4, 2], Player(P1), from_guard);
            log.extend(answer_as(&mut live, P0, split));
            combat_pause(&mut live, &log, &bodies, &[]);
            faith_tally(&live, guard, handle, 0);
            let incoming = 4 - from_guard;
            let [first, _] =
                prevention_options(live.state(), Object(guard), sources, [incoming, 4]);
            choose_and_pause(&mut live, &mut log, &bodies, &[], first);
            faith_tally(&live, guard, handle, 1);
            let [dino, beast] =
                prevention_options(live.state(), Object(guard), sources, [incoming - 1, 4]);
            let (guard_hit, lives) = if from_guard == 1 {
                choose_and_pause(&mut live, &mut log, &bodies, &[], beast);
                faith_tally(&live, guard, handle, 2);
                let [index, _] = prevention_options(live.state(), Object(guard), sources, [2, 3]);
                log.extend(answer_as(
                    &mut live,
                    P0,
                    GameAction::ChooseReplacement { index },
                ));
                (1, [19, 18])
            } else {
                log.extend(answer_as(
                    &mut live,
                    P0,
                    GameAction::ChooseReplacement { index: dino },
                ));
                (0, [18, 18])
            };
            combat_hits(
                &log,
                &[
                    (dreadmaw, Object(guard), guard_hit),
                    (dreadmaw, Player(P0), from_guard),
                    (dreadmaw, Player(P1), 2),
                    (baloth, Object(guard), 3),
                    (guard, Object(returned_to), 1),
                ],
                Some((Object(guard), 3)),
            );
            // CR 122.1a + CR 615.5 + CR 704.5g. Three counters save Guard
            // before state-based actions, including at four marked damage.
            let added: u32 = log
                .iter()
                .filter_map(|event| match event {
                    GameEvent::CounterAdded {
                        object_id,
                        counter_type: CounterType::Plus1Plus1,
                        count,
                        actor,
                        ..
                    } => {
                        assert_eq!((*object_id, *actor), (guard, P0));
                        Some(*count)
                    }
                    _ => None,
                })
                .sum();
            assert_eq!(added, 3);
            assert_eq!(counters(&live, guard), 3);
            let survivor = &live.state().objects[&guard];
            assert_eq!(
                (
                    survivor.power(Reader::Outside),
                    survivor.toughness(Reader::Outside)
                ),
                (Some(4), Some(7))
            );
            assert!(budgets(live.state()).is_empty());
            assert!(live.state().objects[&guard]
                .replacement_definitions
                .as_slice()
                .iter()
                .all(|def| def.is_consumed));
            assert_eq!(
                damage_marked(&live, baloth),
                u32::from(returned_to == baloth)
            );
            combat_done(
                &live,
                dreadmaw,
                guard,
                lives,
                Some(guard_hit + 3),
                u32::from(returned_to == dreadmaw),
            );
        }
    }

    #[test]
    fn combat_shared_test_of_faith_counts_selected_and_forced_points_once() {
        for order in [DreadmawFirst, DreadmawLast] {
            shared_faith_duel(order);
        }
    }

    fn guard_orders(state: &GameState, count: usize) -> &[engine::types::ability::DamageOperation] {
        let pass = state
            .pending_combat_lifelink
            .as_ref()
            .unwrap()
            .replacement
            .as_ref()
            .unwrap();
        let Some(engine::types::ability::DamageDecision::Order {
            player: P0,
            options,
        }) = pass.redirect.as_ref().unwrap().decision.as_ref()
        else {
            panic!("expected P0 to order simultaneous operations");
        };
        assert_eq!(options.len(), count);
        assert!(matches!(&state.waiting_for, WaitingFor::ReplacementChoice {
            kind: ReplacementChoiceKind::DamageBatch, candidates, ..
        } if candidates.len() == count));
        options
    }

    fn original_operation(
        state: &GameState,
        dealer: ObjectId,
        recipient: TargetRef,
        destination: Option<TargetRef>,
        incoming: u32,
        max: u32,
    ) -> usize {
        operation_for(state, P0, |op| {
            op.destination == destination
                && matches!(op.rows.as_slice(), [row]
                if row.source == Some(dealer) && row.origin == recipient
                    && row.recipient == recipient && row.via.is_empty()
                    && (row.incoming, row.max) == (incoming, max))
        })
    }

    // CR 614.9 + CR 615.7. The floating spell has no display
    // host. Check its exact replacement ID on the parked child.
    fn redirected_faith(
        state: &GameState,
        guard: ObjectId,
        bears: &[ObjectId],
        hawk: ObjectId,
        way_id: engine::types::proposed_event::ReplacementId,
        incoming: u32,
    ) -> usize {
        let options = guard_orders(state, bears.len() + 1);
        for &bear in bears {
            original_operation(state, bear, Object(guard), None, 2, 1);
        }
        let index = operation_for(state, P0, |op| {
            op.destination.is_none()
                && matches!(op.rows.as_slice(), [row]
                    if row.source == Some(hawk) && row.origin == Player(P0)
                        && row.recipient == Object(guard)
                        && (row.incoming, row.max) == (incoming, 1))
        });
        let pass = state
            .pending_combat_lifelink
            .as_ref()
            .unwrap()
            .replacement
            .as_ref()
            .unwrap();
        let mut ids = std::collections::HashSet::new();
        for option in options {
            assert!(ids.insert(option.occurrence));
            let hit = pass
                .entries
                .iter()
                .filter_map(|entry| entry.occurrence.as_ref())
                .find(|hit| hit.id == option.occurrence)
                .unwrap();
            if option.occurrence == options[index].occurrence {
                assert_eq!(hit.via, [way_id]);
            } else {
                assert!(hit.via.is_empty());
            }
        }
        index
    }

    // CR 616.2. The remaining local prompt belongs to Nighthawk alone.
    fn independent_way(
        r: &GameRunner,
        hawk: ObjectId,
        guard: ObjectId,
        handle: ReplacementContinuationId,
    ) -> usize {
        assert_redirect_damage_choice(
            r,
            P0,
            hawk,
            r.state().objects[&hawk].incarnation,
            Player(P0),
            2,
        );
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::ReplacementChoice {
                kind: ReplacementChoiceKind::Order,
                ..
            }
        ));
        assert_unspent_redirect(r.state(), Player(P1), hawk);
        let state = r.state();
        let pending = state.pending_replacement.as_ref().unwrap();
        let [entry] = state
            .pending_combat_lifelink
            .as_ref()
            .unwrap()
            .prevention_tally
            .as_slice()
        else {
            panic!("Faith must be fully spent before the local order");
        };
        assert_eq!(entry.recipient, Object(guard));
        assert_eq!(entry.amount, 3);
        assert_eq!(entry.runtime_execute, Some(handle));
        let [first, second] = pending.candidates.as_slice() else {
            panic!("expected Hands and Way");
        };
        let shields = [first, second].map(|rid| {
            assert_eq!(rid.source, ObjectId(0));
            &state.pending_damage_replacements[usize::try_from(rid.index).unwrap()].shield_kind
        });
        match shields {
            [ShieldKind::Redirection { .. }, ShieldKind::Prevention { .. }] => 0,
            [ShieldKind::Prevention { .. }, ShieldKind::Redirection { .. }] => 1,
            _ => panic!("expected local Harm's Way and Mending Hands"),
        }
    }

    #[derive(Clone, Copy)]
    enum NighthawkRoute {
        GuardWithHands,
        GuardOnly,
        PlayerWithHands,
    }

    // CR 510.1d + CR 510.2 + CR 101.4c. Create and declare the attackers
    // in the same order. Only the Bears are blocked by Palace Guard.
    fn nighthawk_duel<const N: usize>(hawk_slot: usize, route: NighthawkRoute) {
        use NighthawkRoute::*;
        let mut s = GameScenario::new_n_player(2, 42);
        s.at_phase(Phase::End);
        for seat in [P0, P1] {
            s.with_library_top(seat, &["Plains"; 4]);
        }
        let attackers: [_; N] = std::array::from_fn(|slot| {
            let name = if slot == hawk_slot {
                "Vampire Nighthawk"
            } else {
                "Grizzly Bears"
            };
            card(&mut s, P1, name, Zone::Battlefield)
        });
        let hawk = attackers[hawk_slot];
        let bears: Vec<_> = attackers.into_iter().filter(|&id| id != hawk).collect();
        let guard = card(&mut s, P0, "Palace Guard", Zone::Battlefield);
        let faith = card(&mut s, P0, "Test of Faith", Zone::Hand);
        let hands = match route {
            GuardOnly => None,
            GuardWithHands | PlayerWithHands => Some(card(&mut s, P0, "Mending Hands", Zone::Hand)),
        };
        let way = card(&mut s, P0, "Harm's Way", Zone::Hand);
        let destination = match route {
            GuardWithHands | GuardOnly => Object(guard),
            PlayerWithHands => Player(P1),
        };
        for _ in 0..4 {
            s.add_basic_land(P0, engine::types::mana::ManaColor::White);
        }
        let blocks: Vec<_> = bears.iter().map(|&id| (guard, id)).collect();
        let mut r = declare_blocks(s, attackers, &blocks);
        let returned_to = r.state().combat.as_ref().unwrap().blocker_to_attacker[&guard][0];
        assert!(bears.contains(&returned_to));
        passage(&mut r, P0, faith, guard);
        let handle = faith_shield(&r, guard, 3);
        if let Some(spell) = hands {
            pass_to_redirect_seat(&mut r, P0);
            r.cast(spell).target_player(P0).commit();
            resolve_top(&mut r);
            assert_eq!(r.state().objects[&spell].zone, Zone::Graveyard);
        }
        combat_shield(&mut r, way, destination.clone(), hawk);
        let mut bodies = attackers.to_vec();
        bodies.push(guard);
        let mut events = Vec::new();
        for _ in 0..2 {
            events.extend(r.act(GameAction::PassPriority).unwrap().events);
        }
        bind(&mut r);
        combat_pause(&mut r, &events, &bodies, &[2]);
        let capacity = if hands.is_some() { 4 } else { 0 };
        hands_remaining(r.state(), capacity);
        assert_unspent_redirect(r.state(), destination.clone(), hawk);
        faith_tally(&r, guard, handle, 0);
        let mut hits = vec![(guard, Object(returned_to), 1)];
        let marks = match route {
            GuardWithHands | GuardOnly => {
                // CR 616.2. No redirected child exists yet. Only actual
                // competition for Faith limits a Bear to one point.
                let options = guard_orders(r.state(), N + usize::from(hands.is_some()));
                for &bear in &bears {
                    let max = if bears.len() == 1 { 2 } else { 1 };
                    original_operation(r.state(), bear, Object(guard), None, 2, max);
                }
                if hands.is_some() {
                    original_operation(r.state(), hawk, Player(P0), None, 2, 2);
                }
                let index =
                    original_operation(r.state(), hawk, Player(P0), Some(destination), 2, 2);
                let way_id = options[index].rid;
                choose_and_pause(&mut r, &mut events, &bodies, &[], index);

                for spent in 0..2 {
                    faith_tally(&r, guard, handle, spent);
                    hands_remaining(r.state(), capacity);
                    let index = redirected_faith(r.state(), guard, &bears, hawk, way_id, 2 - spent);
                    events.extend(answer_as(
                        &mut r,
                        P0,
                        GameAction::ChooseReplacement { index },
                    ));
                    if spent == 0 || bears.len() == 2 {
                        combat_pause(&mut r, &events, &bodies, &[]);
                    }
                }
                hits.push((bears[0], Object(guard), 1));
                if let [a, b] = bears[..] {
                    faith_tally(&r, guard, handle, 2);
                    hands_remaining(r.state(), capacity);
                    guard_orders(r.state(), 2);
                    let [index, _] = prevention_options(r.state(), Object(guard), [a, b], [2, 2]);
                    events.extend(answer_as(
                        &mut r,
                        P0,
                        GameAction::ChooseReplacement { index },
                    ));
                    hits.push((b, Object(guard), 2));
                    3
                } else {
                    // The remaining Faith point is forced on the only Bear.
                    1
                }
            }
            PlayerWithHands => {
                // CR 615.7 + CR 616.2. A redirect to P1 cannot feed Faith.
                let [a, b] = bears[..] else {
                    panic!("expected two Bears")
                };
                for spent in 0..2 {
                    guard_orders(r.state(), 2);
                    faith_tally(&r, guard, handle, spent);
                    let [index, _] =
                        prevention_options(r.state(), Object(guard), [a, b], [2 - spent, 2]);
                    choose_and_pause(&mut r, &mut events, &bodies, &[2], index);
                    hands_remaining(r.state(), 4);
                }
                let index = independent_way(&r, hawk, guard, handle);
                events.extend(answer_as(
                    &mut r,
                    P0,
                    GameAction::ChooseReplacement { index },
                ));
                hits.extend([(b, Object(guard), 1), (hawk, Player(P1), 2)]);
                1
            }
        };
        // CR 702.2b + CR 120.3f. Only damage actually dealt by Nighthawk
        // can destroy Guard or gain life for P1.
        combat_hits(&events, &hits, Some((Object(guard), 3)));
        let mut changes: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                GameEvent::LifeChanged {
                    player_id, amount, ..
                } => Some((*player_id, *amount)),
                _ => None,
            })
            .collect();
        changes.sort_unstable();
        match route {
            PlayerWithHands => assert_eq!(changes, [(P1, -2), (P1, 2)]),
            GuardWithHands | GuardOnly => assert!(changes.is_empty()),
        }
        assert_eq!(counters(&r, guard), 3);
        let survivor = &r.state().objects[&guard];
        assert_eq!(
            (
                survivor.power(Reader::Outside),
                survivor.toughness(Reader::Outside)
            ),
            (Some(4), Some(7))
        );
        assert!(budgets(r.state()).is_empty());
        hands_remaining(r.state(), capacity);
        combat_done(&r, returned_to, guard, [20, 20], Some(marks), 1);
    }

    #[test]
    fn combat_pending_redirect_can_join_two_bears_before_faith_in_either_order() {
        for slot in [0, 2] {
            nighthawk_duel::<3>(slot, NighthawkRoute::GuardWithHands);
        }
    }

    #[test]
    fn combat_singleton_faith_and_redirect_are_ordered_before_either_is_spent() {
        for slot in [0, 1] {
            for route in [NighthawkRoute::GuardWithHands, NighthawkRoute::GuardOnly] {
                nighthawk_duel::<2>(slot, route);
            }
        }
    }

    // CR 510.2 + CR 615.5 + CR 616.1 + CR 101.4: the active player
    // orders their prevention counters before the defending player.
    #[test]
    fn combat_orders_mixed_prevention_counters_active_player_first() {
        let mut s = GameScenario::new_n_player(2, 42);
        s.at_phase(Phase::End);
        for seat in [P0, P1] {
            s.with_library_top(seat, &["Plains"; 4]);
            for _ in 0..2 {
                s.add_basic_land(seat, engine::types::mana::ManaColor::White);
            }
        }
        let [a, b] = [(); 2].map(|()| card(&mut s, P1, "Grizzly Bears", Zone::Battlefield));
        let blocker = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
        card(&mut s, P0, "Vigor", Zone::Battlefield);
        let scales = [P1, P0].map(|seat| {
            card(&mut s, seat, "Doubling Season", Zone::Battlefield);
            card(&mut s, seat, "Hardened Scales", Zone::Battlefield)
        });
        let faith = card(&mut s, P1, "Test of Faith", Zone::Hand);
        let way = card(&mut s, P0, "Harm's Way", Zone::Hand);
        let mut r = block_one(s, [a, b], a, blocker);
        passage(&mut r, P1, faith, a);
        combat_shield(&mut r, way, Player(P1), b);
        for _ in 0..2 {
            r.act(GameAction::PassPriority).unwrap();
        }
        for (seat, source) in [P1, P0].into_iter().zip(scales) {
            let WaitingFor::ReplacementChoice {
                player, candidates, ..
            } = &r.state().waiting_for
            else {
                panic!(
                    "expected a counter choice for {seat:?}, got {:?}",
                    r.state().waiting_for
                );
            };
            assert_eq!(*player, seat);
            let index = candidates
                .iter()
                .position(|c| c.source_id == source)
                .unwrap();
            r = reload_redirect(&r);
            r.act(GameAction::ChooseReplacement { index }).unwrap();
        }
        assert_eq!([a, blocker].map(|id| counters(&r, id)), [6, 6]);
        combat_done(&r, a, blocker, [20, 18], Some(0), 0);
    }

    // CR 615.7. Before redirection, only Baloth can spend Faith's three points.
    #[test]
    fn combat_uncontested_faith_caps_the_joint_order_at_remaining_capacity() {
        for hawk_slot in [0, 1] {
            let mut s = GameScenario::new_n_player(2, 42);
            s.at_phase(Phase::End);
            for seat in [P0, P1] {
                s.with_library_top(seat, &["Plains"; 4]);
            }
            let attackers = std::array::from_fn::<_, 2, _>(|slot| {
                let name = if slot == hawk_slot {
                    "Vampire Nighthawk"
                } else {
                    "Rumbling Baloth"
                };
                card(&mut s, P1, name, Zone::Battlefield)
            });
            let hawk = attackers[hawk_slot];
            let baloth = attackers[1 - hawk_slot];
            let guard = card(&mut s, P0, "Palace Guard", Zone::Battlefield);
            let faith = card(&mut s, P0, "Test of Faith", Zone::Hand);
            let way = card(&mut s, P0, "Harm's Way", Zone::Hand);
            for _ in 0..3 {
                s.add_basic_land(P0, engine::types::mana::ManaColor::White);
            }
            let mut r = block_one(s, attackers, baloth, guard);
            passage(&mut r, P0, faith, guard);
            let handle = faith_shield(&r, guard, 3);
            combat_shield(&mut r, way, Object(guard), hawk);
            let mut events = Vec::new();
            for _ in 0..2 {
                events.extend(r.act(GameAction::PassPriority).unwrap().events);
            }
            bind(&mut r);
            combat_pause(&mut r, &events, &[baloth, hawk, guard], &[2]);
            faith_tally(&r, guard, handle, 0);
            guard_orders(r.state(), 2);
            original_operation(r.state(), hawk, Player(P0), Some(Object(guard)), 2, 2);
            let index = original_operation(r.state(), baloth, Object(guard), None, 4, 3);
            events.extend(answer_as(
                &mut r,
                P0,
                GameAction::ChooseReplacement { index },
            ));
            combat_hits(
                &events,
                &[
                    (baloth, Object(guard), 1),
                    (hawk, Object(guard), 2),
                    (guard, Object(baloth), 1),
                ],
                Some((Object(guard), 3)),
            );
            // CR 702.2b + CR 120.3f. Redirected Nighthawk damage has deathtouch and lifelink.
            combat_done(&r, baloth, guard, [20, 22], None, 1);
        }
    }

    #[test]
    fn combat_redirect_away_from_guard_keeps_the_local_order_independent() {
        nighthawk_duel::<3>(2, NighthawkRoute::PlayerWithHands);
    }

    // CR 510.2 + CR 614.9 + CR 615.7. Cadet spends the first point alone.
    // Only after both redirects do two sources compete for the remaining two.
    #[test]
    fn combat_test_of_faith_counts_the_first_point_once_after_late_redirects() {
        let mut s = GameScenario::new_n_player(2, 42);
        s.at_phase(Phase::End);
        for seat in [P0, P1] {
            s.with_library_top(seat, &["Plains"; 4]);
        }
        let cadet = card(&mut s, P1, "Eager Cadet", Zone::Battlefield);
        let bears = [(); 2].map(|_| card(&mut s, P1, "Grizzly Bears", Zone::Battlefield));
        let guard = card(&mut s, P0, "Palace Guard", Zone::Battlefield);
        let faith = card(&mut s, P0, "Test of Faith", Zone::Hand);
        let hands = card(&mut s, P0, "Mending Hands", Zone::Hand);
        let ways = [(); 2].map(|_| card(&mut s, P0, "Harm's Way", Zone::Hand));
        for _ in 0..5 {
            s.add_basic_land(P0, engine::types::mana::ManaColor::White);
        }
        let bodies = [cadet, bears[0], bears[1], guard];
        let mut r = block_one(s, [cadet, bears[0], bears[1]], cadet, guard);
        passage(&mut r, P0, faith, guard);
        let handle = faith_shield(&r, guard, 3);
        pass_to_redirect_seat(&mut r, P0);
        r.cast(hands).target_player(P0).commit();
        resolve_top(&mut r);
        for (way, bear) in ways.into_iter().zip(bears) {
            combat_shield(&mut r, way, Object(guard), bear);
        }

        let mut events = Vec::new();
        for _ in 0..2 {
            events.extend(r.act(GameAction::PassPriority).unwrap().events);
        }
        bind(&mut r);
        combat_pause(&mut r, &events, &bodies, &[2, 2]);
        // CR 101.4c + CR 616.2. Choose the Cadet prefix while both Ways
        // can still introduce another dealer to Guard's shield.
        faith_tally(&r, guard, handle, 0);
        hands_remaining(r.state(), 4);
        guard_orders(r.state(), 5);
        prevention_options(r.state(), Player(P0), bears, [2, 2]);
        for bear in bears {
            original_operation(r.state(), bear, Player(P0), Some(Object(guard)), 2, 2);
        }
        let index = original_operation(r.state(), cadet, Object(guard), None, 1, 1);
        choose_and_pause(&mut r, &mut events, &bodies, &[2, 2], index);
        faith_tally(&r, guard, handle, 1);
        hands_remaining(r.state(), 4);
        prevention_options(r.state(), Player(P0), bears, [2, 2]);
        let batch = r.state().pending_combat_lifelink.as_ref().unwrap();
        assert!(matches!(batch.prevention_tally.as_slice(), [entry]
            if entry.recipient == Object(guard) && entry.amount == 1));

        // CR 616.1f. Choose the other Way before preventing a redirected hit.
        for (bear, remaining) in [(bears[0], &[2][..]), (bears[1], &[][..])] {
            let index = operation_for(r.state(), P0, |op| {
                op.destination == Some(Object(guard))
                    && matches!(op.rows.as_slice(), [row]
                        if row.source == Some(bear) && row.recipient == Player(P0)
                            && row.incoming == 2)
            });
            choose_and_pause(&mut r, &mut events, &bodies, remaining, index);
            hands_remaining(r.state(), 4);
        }

        let prevent = |state: &GameState, bear| {
            operation_for(state, P0, |op| {
                op.destination.is_none()
                    && matches!(op.rows.as_slice(), [row]
                        if row.source == Some(bear) && row.origin == Player(P0)
                            && row.recipient == Object(guard) && (row.incoming, row.max) == (2, 1))
            })
        };
        let first = prevent(r.state(), bears[0]);
        choose_and_pause(&mut r, &mut events, &bodies, &[], first);
        let index = prevent(r.state(), bears[1]);
        events.extend(answer_as(
            &mut r,
            P0,
            GameAction::ChooseReplacement { index },
        ));

        // CR 615.5 + CR 122.1a. The aggregate includes Cadet exactly once.
        combat_hits(
            &events,
            &[
                (guard, Object(cadet), 1),
                (bears[0], Object(guard), 1),
                (bears[1], Object(guard), 1),
            ],
            Some((Object(guard), 3)),
        );
        assert_eq!(counters(&r, guard), 3);
        let survivor = &r.state().objects[&guard];
        assert_eq!(
            (
                survivor.power(Reader::Outside),
                survivor.toughness(Reader::Outside)
            ),
            (Some(4), Some(7))
        );
        assert_eq!(r.state().objects[&cadet].zone, Zone::Graveyard);
        assert!(budgets(r.state()).is_empty());
        hands_remaining(r.state(), 4);
        combat_done(&r, bears[0], guard, [20, 20], Some(2), 0);
    }

    // CR 101.4d + CR 616.2. The new recipient gives active P1 an order
    // before P0 may allocate the remaining, independently bound shield.
    #[test]
    fn combat_first_allocation_survives_the_redirected_childs_order() {
        let (mut s, attacker, bear, first) = trample_board(2, "Grizzly Bears");
        let second = card(&mut s, P0, "Harm's Way", Zone::Hand);
        let spare = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
        let spells = [(); 2].map(|_| card(&mut s, P1, "Shielded Passage", Zone::Hand));
        for seat in [P0, P1, P1] {
            s.add_basic_land(seat, engine::types::mana::ManaColor::White);
        }
        let mut r = block(s, attacker, bear);
        for spell in spells {
            passage(&mut r, P1, spell, spare);
        }
        combat_shield(&mut r, first, Object(spare), attacker);
        combat_shield(&mut r, second, Player(P1), attacker);
        let pin = r.state().objects[&attacker].incarnation;
        let bodies = [attacker, bear, spare];
        let mut events = assign(&mut r, attacker, bear, 2, 4);
        bind(&mut r);
        combat_pause(&mut r, &events, &bodies, &[2, 2]);
        let index = trample_operation(r.state(), attacker, bear, [2, 4], Object(spare));
        assert_ne!(
            index,
            trample_operation(r.state(), attacker, bear, [2, 4], Player(P1))
        );
        events.extend(answer_as(
            &mut r,
            P0,
            GameAction::ChooseReplacement { index },
        ));
        combat_pause(&mut r, &events, &bodies, &[2, 2]);
        let first = trample_split(&r, attacker, bear, [2, 4], Object(spare), 0);
        let stale = issued(r.state(), P0, &first);
        events.extend(answer_as(&mut r, P0, first));
        combat_pause(&mut r, &events, &bodies, &[2]);
        assert_redirect_damage_choice(&r, P1, attacker, pin, Object(spare), 2);
        let WaitingFor::ReplacementChoice {
            kind: ReplacementChoiceKind::Order,
            candidates,
            ..
        } = &r.state().waiting_for
        else {
            panic!("the redirected hit belongs to P1's two Passages");
        };
        assert_eq!(candidates.len(), 2);
        assert!(candidates.iter().all(|c| c.source_id == spare));
        events.extend(order(&mut r, 1));
        combat_pause(&mut r, &events, &bodies, &[2]);
        let split = trample_split(&r, attacker, bear, [2, 2], Player(P1), 1);
        reject(&mut r, P0, stale);
        events.extend(answer_as(&mut r, P0, split));
        combat_hits(
            &events,
            &[
                (attacker, Player(P0), 1),
                (attacker, Object(bear), 1),
                (attacker, Player(P1), 2),
                (bear, Object(attacker), 2),
            ],
            Some((Object(spare), 2)),
        );
        assert_eq!(r.state().objects[&spare].zone, Zone::Battlefield);
        assert_eq!(damage_marked(&r, spare), 0);
        assert!(budgets(r.state()).is_empty());
        combat_done(&r, attacker, bear, [19, 18], Some(1), 2);
    }

    // CR 120.4b + CR 603.2c + CR 510.3a. Both redirected shares converge
    // before Jackal Pup triggers. Its damage resolves only after priority passes.
    #[test]
    fn combat_converged_pup_hit_triggers_once() {
        let (mut s, attacker, bear, way) = trample_board(2, "Grizzly Bears");
        let pup = card(&mut s, P1, "Jackal Pup", Zone::Battlefield);
        let mut r = block(s, attacker, bear);
        combat_shield(&mut r, way, Object(pup), attacker);
        let events = assign(&mut r, attacker, bear, 2, 4);
        bind(&mut r);
        combat_pause(&mut r, &events, &[attacker, bear, pup], &[2]);
        let split = trample_split(&r, attacker, bear, [2, 4], Object(pup), 1);
        let events = answer_as(&mut r, P0, split);
        combat_hits(
            &events,
            &[
                (attacker, Object(pup), 2),
                (attacker, Player(P0), 3),
                (attacker, Object(bear), 1),
                (bear, Object(attacker), 2),
            ],
            None,
        );
        assert_eq!(r.state().objects[&pup].zone, Zone::Graveyard);
        assert!(budgets(r.state()).is_empty());
        assert_eq!([r.life(P0), r.life(P1)], [17, 20]);
        assert!(r.state().combat.as_ref().unwrap().regular_damage_done);
        assert!(r.state().pending_combat_lifelink.is_none());
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
        assert_eq!(r.state().stack.len(), 1);
        let trigger = r.state().stack.back().unwrap();
        assert_eq!(trigger.controller, P1);
        assert!(
            matches!(&trigger.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == pup)
        );
        let events = resolve_top(&mut r);
        assert!(events.iter().any(|e| matches!(e, GameEvent::DamageDealt {
            source_id, target: Player(P1), amount: 2, is_combat: false, ..
        } if *source_id == pup)));
        combat_done(&r, attacker, bear, [17, 18], Some(1), 2);
    }

    // CR 616.1 + CR 614.9. Only P0 can order the effects and allocate
    // this shield. Neither an index nor a dense vector identifies the wait.
    #[test]
    fn combat_joint_replies_are_bound_to_the_issued_prompt() {
        let (mut r, attacker, bear) = competing_trample();
        private_prompt(r.state(), P1);
        let index = trample_operation(r.state(), attacker, bear, [2, 4], Player(P1));
        let action = GameAction::ChooseReplacement { index };
        assert!(AiDecisionContract::issue(r.state(), P0).contains_action(r.state(), &action));
        let old = issued(r.state(), P0, &action);
        reject(&mut r, P1, old.clone());
        let before = snapshot(r.state());
        assert!(apply_with_rejection(r.state_mut(), P0, action.clone()).is_err());
        assert_eq!(snapshot(r.state()), before);
        assert!(apply(
            r.state_mut(),
            P0,
            GameAction::ChooseReplacement { index: usize::MAX }
        )
        .is_err());
        assert_eq!(snapshot(r.state()), before);

        let mut events = answer_as(&mut r, P0, action);
        combat_pause(&mut r, &events, &[attacker, bear], &[2]);
        private_prompt(r.state(), P1);
        let split = trample_split(&r, attacker, bear, [2, 4], Player(P1), 1);
        let valid = issued(r.state(), P0, &split);
        assert_ne!(old.interaction_id, valid.interaction_id);
        reject(
            &mut r,
            P0,
            InteractionSubmission {
                interaction_id: old.interaction_id,
                response: valid.response.clone(),
            },
        );
        reject(&mut r, P1, valid.clone());
        let InteractionResponse::AssignAmounts { assignments } = &valid.response else {
            panic!("expected occurrence assignments");
        };
        let first = assignments[0].clone();
        for assignments in [vec![first.clone()], vec![first.clone(), first]] {
            reject(
                &mut r,
                P0,
                InteractionSubmission {
                    interaction_id: valid.interaction_id.clone(),
                    response: InteractionResponse::AssignAmounts { assignments },
                },
            );
        }
        let before = snapshot(r.state());
        assert!(apply_with_rejection(r.state_mut(), P0, split.clone()).is_err());
        assert_eq!(snapshot(r.state()), before);
        events.extend(answer_as(&mut r, P0, split));
        combat_hits(
            &events,
            &[
                (attacker, Player(P0), 3),
                (attacker, Player(P1), 2),
                (bear, Object(attacker), 2),
            ],
            Some((Object(bear), 1)),
        );
        assert!(budgets(r.state()).is_empty());
        combat_done(&r, attacker, bear, [17, 18], Some(0), 2);
    }

    // CR 400.7 + CR 614.5. Restore must reproduce the live dealer, operation,
    // and exact member set before accepting an allocation or order.
    #[test]
    fn combat_restore_rejects_inconsistent_owners_and_damage_rows() {
        use engine::types::ability::DamageDecision;
        use engine::types::game_state::PendingCombatDamageReplacement;

        fn reject_pass(r: &GameRunner, corrupt: impl FnOnce(&mut PendingCombatDamageReplacement)) {
            let mut state = r.state().clone();
            let batch = state.pending_combat_lifelink.as_mut().unwrap();
            corrupt(batch.replacement.as_mut().unwrap());
            assert!(PersistedGameState::capture(state)
                .into_game_state()
                .is_err());
        }

        let (mut r, attacker, bear) = trample_wait(2, Player(P1));
        let split = trample_split(&r, attacker, bear, [2, 4], Player(P1), 1);
        let reply = issued(r.state(), P0, &split);
        private_prompt(r.state(), P1);
        reject_pass(&r, |pass| {
            let mut hits = pass
                .entries
                .iter_mut()
                .filter(|e| e.context.source_id == attacker)
                .map(|e| e.occurrence.as_mut().unwrap());
            let first = hits.next().unwrap().id;
            hits.next().unwrap().id = first;
        });
        reject_pass(&r, |pass| {
            let hit = pass
                .entries
                .iter_mut()
                .find(|e| e.context.source_id == attacker)
                .unwrap();
            hit.context.source_incarnation = Some(r.state().objects[&attacker].incarnation + 1);
        });
        reject_pass(&r, |pass| {
            pass.resolved.pop().unwrap();
        });
        reject_pass(&r, |pass| {
            pass.redirect = None;
        });
        let mut wrong = r.state().clone();
        let WaitingFor::DistributeAmong {
            scope: DistributionScope::DamageReplacement { rows, .. },
            ..
        } = &mut wrong.waiting_for
        else {
            panic!("expected allocation");
        };
        rows[0].incoming += 1;
        assert!(PersistedGameState::capture(wrong)
            .into_game_state()
            .is_err());
        let mut missing = r.state().clone();
        missing.waiting_for = WaitingFor::Priority { player: P1 };
        assert!(PersistedGameState::capture(missing)
            .into_game_state()
            .is_err());
        r = reload_redirect(&r);
        let events = submit_interaction(r.state_mut(), P0, reply)
            .unwrap()
            .result
            .events;
        combat_hits(
            &events,
            &[
                (attacker, Object(bear), 1),
                (attacker, Player(P0), 3),
                (attacker, Player(P1), 2),
                (bear, Object(attacker), 2),
            ],
            None,
        );
        assert!(budgets(r.state()).is_empty());
        combat_done(&r, attacker, bear, [17, 18], Some(1), 2);

        let (r, attacker, bear) = competing_trample();
        let index = trample_operation(r.state(), attacker, bear, [2, 4], Player(P1));
        reject_pass(&r, |pass| {
            let Some(DamageDecision::Order { options, .. }) =
                pass.redirect.as_mut().unwrap().decision.as_mut()
            else {
                panic!("expected parked order");
            };
            let def = options[index].definition.as_mut().unwrap();
            def.redirect_target = Some(TargetFilter::SpecificPlayer { id: P0 });
        });
    }

    // CR 104.3a + CR 800.4a + CR 614.9. The departed destination cannot
    // receive a share. The original assignment stands without a new choice.
    #[test]
    fn combat_departing_destination_releases_the_original_assignment() {
        let (mut r, attacker, bear) = trample_wait(3, Player(P2));
        let split = trample_split(&r, attacker, bear, [2, 4], Player(P2), 1);
        let stale = issued(r.state(), P0, &split);
        let events = r.act(GameAction::Concede { player_id: P2 }).unwrap().events;
        combat_hits(
            &events,
            &[
                (attacker, Player(P0), 4),
                (attacker, Object(bear), 2),
                (bear, Object(attacker), 2),
            ],
            None,
        );
        combat_done(&r, attacker, bear, [16, 20], None, 2);
        reject(&mut r, P0, stale);
    }

    // CR 104.1 + CR 104.3a. A duel ends immediately, before delivery.
    #[test]
    fn combat_duel_concession_retires_the_allocation_without_damage() {
        let (mut r, attacker, bear) = trample_wait(2, Player(P1));
        let split = trample_split(&r, attacker, bear, [2, 4], Player(P1), 1);
        let stale = issued(r.state(), P0, &split);
        let events = r.act(GameAction::Concede { player_id: P1 }).unwrap().events;
        combat_hits(&events, &[], None);
        assert!(matches!(
            r.state().waiting_for,
            WaitingFor::GameOver { winner: Some(P0) }
        ));
        assert!(r.state().pending_combat_lifelink.is_none());
        assert!(r.state().pending_replacement.is_none());
        assert_eq!(r.life(P0), 20);
        assert_eq!(r.state().objects[&bear].zone, Zone::Battlefield);
        assert_eq!(damage_marked(&r, bear), 0);
        reject(&mut r, P0, stale);
    }
}
