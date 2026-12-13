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
    runner.state().objects[&id].damage_marked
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
        outcome.state().objects[&wall].damage_marked,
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
            source_id,
            target: TargetRef::Object(id),
            amount: 2,
        } if *source_id == prevention_source && *id == wall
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
    assert_eq!(runner.state().objects[&elf].power, Some(4));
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
            .counters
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
    assert_eq!(runner.state().objects[&fighter].power, Some(7));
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
    assert_eq!(runner.state().objects[&elf].power, Some(7));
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
    assert_eq!(outcome.state().objects[&wall].damage_marked, 1);
    assert_eq!(outcome.life_delta(P1), -5);
    assert_eq!(outcome.state().objects[&crusader].damage_marked, 1);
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
        assert_eq!(runner.state().objects[&target].toughness, Some(5));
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
            .counters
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
    assert_eq!(fight.state().objects[&defender].damage_marked, 7);
    assert_eq!(fight.state().objects[&attacker].damage_marked, 0);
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
    assert_eq!(result.state().objects[&nomads].damage_marked, 4);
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
