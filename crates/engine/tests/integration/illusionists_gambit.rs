use crate::support::shared_card_db;
use engine::game::combat::{compute_attack_tax, validate_attack_declaration, AttackTarget};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Duration, ReplacementDefinition, ReplacementMode, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::{ExtraPhaseId, ObjectId};
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

fn setup(players: u8) -> GameScenario {
    let mut scenario = GameScenario::new_n_player(players, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn priority(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..3 {
        match runner.state().waiting_for {
            WaitingFor::Priority { player: holder } if holder == player => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).unwrap();
            }
            ref prompt => panic!("expected priority, got {prompt:?}"),
        }
    }
    panic!("no priority for {player:?}");
}

fn advance(runner: &mut GameRunner, phase: Phase) {
    for _ in 0..40 {
        if runner.state().phase == phase {
            return;
        }
        match &runner.state().waiting_for {
            WaitingFor::DeclareBlockers { .. } => runner.declare_blockers(&[]),
            WaitingFor::Priority { .. } => runner.act(GameAction::PassPriority),
            prompt => panic!("unexpected prompt before {phase:?}: {prompt:?}"),
        }
        .unwrap();
    }
    panic!("did not reach {phase:?}");
}

fn attack(runner: &mut GameRunner, attackers: &[ObjectId]) {
    let attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P0)))
        .collect();
    runner.declare_attackers(&attacks).unwrap();
    advance(runner, Phase::DeclareBlockers);
    // CR 509.1a: nobody is asked when no defender has a creature that could block.
    if matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareBlockers { .. }
    ) {
        runner.declare_blockers(&[]).unwrap();
    }
    priority(runner, P1);
}

fn begin(mut scenario: GameScenario, attackers: &[ObjectId]) -> (GameRunner, ObjectId) {
    let spell = scenario.add_real_card(
        P0,
        "Illusionist's Gambit",
        Zone::Hand,
        shared_card_db().unwrap(),
    );
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    runner.advance_to_combat();
    attack(&mut runner, attackers);
    (runner, spell)
}

fn cast(
    runner: &mut GameRunner,
    player: PlayerId,
    spell: ObjectId,
    mana: ManaType,
    amount: usize,
    target: Option<TargetRef>,
) {
    priority(runner, player);
    for _ in 0..amount {
        runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(mana, ObjectId(0), false, vec![]))
            .unwrap();
    }
    let cast = runner.cast(spell);
    match target {
        Some(TargetRef::Object(id)) => cast.target_object(id),
        Some(TargetRef::Player(id)) => cast.target_player(id),
        None => cast,
    }
    .resolve();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().objects[&spell].zone, Zone::Graveyard);
}

fn gambit(runner: &mut GameRunner, spell: ObjectId) -> ExtraPhaseId {
    assert_eq!(runner.state().phase, Phase::DeclareBlockers);
    let before = runner.state().extra_phases.len();
    cast(runner, P0, spell, ManaType::Blue, 4, None);
    assert_eq!(runner.state().extra_phases.len(), before + 1);
    assert!(runner.state().combat.as_ref().unwrap().attackers.is_empty());
    runner.state().extra_phases.last().unwrap().id
}

fn bindings(runner: &GameRunner, id: ExtraPhaseId) -> usize {
    runner.state().transient_continuous_effects.iter().filter(|effect| matches!(
        effect.duration, Duration::UntilEndOfAddedCombat { entry: Some(entry) } if entry == id
    )).count()
}

fn next_combat(runner: &mut GameRunner) {
    advance(runner, Phase::DeclareAttackers);
    assert_eq!(runner.state().active_player, P1);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::DeclareAttackers { .. }
    ));
}

fn legal(runner: &GameRunner, attacks: &[(ObjectId, AttackTarget)]) -> bool {
    validate_attack_declaration(runner.state(), attacks, &[]).is_ok()
}

// CR 508.1c + CR 508.1d: check both halves independently with a legal defender.
fn bound(runner: &GameRunner, attackers: &[ObjectId]) {
    let mut attacks: Vec<_> = attackers
        .iter()
        .map(|&id| (id, AttackTarget::Player(P2)))
        .collect();
    assert!(legal(runner, &attacks));
    for (i, &id) in attackers.iter().enumerate() {
        assert!(!runner.state().objects[&id].tapped);
        let mut partial = attacks.clone();
        partial.remove(i);
        assert!(!legal(runner, &partial));
        attacks[i].1 = AttackTarget::Player(P0);
        assert!(!legal(runner, &attacks));
        attacks[i].1 = AttackTarget::Player(P2);
    }
}

fn free(runner: &GameRunner, attackers: &[ObjectId]) {
    assert!(legal(runner, &[]));
    for &id in attackers {
        assert!(!runner.state().objects[&id].tapped);
        assert!(legal(runner, &[(id, AttackTarget::Player(P0))]));
    }
}

#[test]
fn removed_attackers_alone_must_attack_another_defender() {
    let db = shared_card_db().unwrap();
    let mut scenario = setup(3);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let angel = scenario.add_real_card(P1, "Serra Angel", Zone::Battlefield, db);
    let idle = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let jace = scenario.add_real_card(P0, "Jace Beleren", Zone::Battlefield, db);
    let (mut runner, spell) = begin(scenario, &[bear, angel]);
    // CR 508.1f + CR 702.20b: vigilance makes the untap a no-op for the Angel.
    assert!(runner.state().objects[&bear].tapped);
    assert!(!runner.state().objects[&angel].tapped);
    let id = gambit(&mut runner, spell);
    assert_eq!(bindings(&runner, id), 4);
    assert!(!runner.state().objects[&bear].tapped);
    assert!(!runner.state().objects[&angel].tapped);
    next_combat(&mut runner);
    // CR 506.4 + CR 510.1: neither removed attacker dealt combat damage.
    assert_eq!(runner.state().players[0].life, 20);
    assert_eq!(runner.state().current_added_combat, Some(id));
    bound(&runner, &[bear, angel]);
    let both = [
        (bear, AttackTarget::Player(P2)),
        (angel, AttackTarget::Player(P2)),
    ];
    assert!(legal(
        &runner,
        &[both[0], both[1], (idle, AttackTarget::Planeswalker(jace))]
    ));
    assert!(!legal(
        &runner,
        &[(bear, AttackTarget::Planeswalker(jace)), both[1]]
    ));
    assert!(legal(
        &runner,
        &[both[0], both[1], (idle, AttackTarget::Player(P0))]
    ));
    runner.declare_attackers(&both).unwrap();
    advance(&mut runner, Phase::PostCombatMain);
    assert_eq!(bindings(&runner, id), 0);
}

fn save(runner: &mut GameRunner, source: ObjectId) {
    priority(runner, P1);
    runner.activate(source, 0).resolve();
    assert_eq!(runner.state().objects[&source].zone, Zone::Graveyard);
    assert!(runner.state().stack.is_empty());
}

// CR 500.8 + CR 511.3: the newer combat intervenes, then a combat added
// during the named one starts after its grants have expired.
#[test]
fn intervening_and_nested_combats_are_free() {
    let db = shared_card_db().unwrap();
    let mut scenario = setup(3);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let angel = scenario.add_real_card(P1, "Serra Angel", Zone::Battlefield, db);
    let first = scenario.add_real_card(P1, "Save Point", Zone::Battlefield, db);
    let nested = scenario.add_real_card(P1, "Save Point", Zone::Battlefield, db);
    let (mut runner, spell) = begin(scenario, &[bear, angel]);
    let id = gambit(&mut runner, spell);
    save(&mut runner, first);
    next_combat(&mut runner);
    runner.state_mut().layers_dirty.mark_full();
    engine::game::layers::flush_layers(runner.state_mut());
    assert_ne!(runner.state().current_added_combat, Some(id));
    assert_eq!(bindings(&runner, id), 4);
    free(&runner, &[bear, angel]);
    runner.declare_attackers(&[]).unwrap();
    advance(&mut runner, Phase::EndCombat);
    next_combat(&mut runner);
    assert_eq!(runner.state().current_added_combat, Some(id));
    bound(&runner, &[bear, angel]);
    runner
        .declare_attackers(&[
            (bear, AttackTarget::Player(P2)),
            (angel, AttackTarget::Player(P2)),
        ])
        .unwrap();
    save(&mut runner, nested);
    advance(&mut runner, Phase::BeginCombat);
    assert_eq!(bindings(&runner, id), 0);
    next_combat(&mut runner);
    free(&runner, &[bear, angel]);
}

#[test]
fn empty_removal_does_not_reuse_the_previous_spells_attackers() {
    let db = shared_card_db().unwrap();
    let mut scenario = setup(3);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let second = scenario.add_real_card(P0, "Illusionist's Gambit", Zone::Hand, db);
    let (mut runner, spell) = begin(scenario, &[bear]);
    let older = gambit(&mut runner, spell);
    assert_eq!(bindings(&runner, older), 2);
    let empty = gambit(&mut runner, second);
    next_combat(&mut runner);
    assert_eq!(runner.state().current_added_combat, Some(empty));
    assert_eq!(bindings(&runner, empty), 0);
    free(&runner, &[bear]);
}

#[test]
fn two_bindings_retire_separately_or_together_on_discard() {
    let db = shared_card_db().unwrap();
    let mut scenario = setup(3);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let angel = scenario.add_real_card(P1, "Serra Angel", Zone::Battlefield, db);
    let save_point = scenario.add_real_card(P1, "Save Point", Zone::Battlefield, db);
    let second = scenario.add_real_card(P0, "Illusionist's Gambit", Zone::Hand, db);
    let silence = scenario.add_real_card(P0, "Moment of Silence", Zone::Hand, db);
    let stop = scenario.add_real_card(P0, "Time Stop", Zone::Hand, db);
    let (mut runner, spell) = begin(scenario, &[bear]);
    let older = gambit(&mut runner, spell);
    save(&mut runner, save_point);
    next_combat(&mut runner);
    attack(&mut runner, &[angel]);
    let newer = gambit(&mut runner, second);
    assert_ne!(older, newer);
    assert_eq!(bindings(&runner, older), 2);
    assert_eq!(bindings(&runner, newer), 2);

    // CR 614.10a: only the grants for the skipped combat expire.
    let mut skip = GameRunner::from_state(runner.state().clone());
    cast(
        &mut skip,
        P0,
        silence,
        ManaType::White,
        1,
        Some(TargetRef::Player(P1)),
    );
    advance(&mut skip, Phase::BeginCombat);
    assert_eq!(bindings(&skip, newer), 0);
    assert_eq!(bindings(&skip, older), 2);
    assert_eq!(skip.state().current_added_combat, Some(older));
    next_combat(&mut skip);
    bound(&skip, &[bear]);

    // CR 724.1d: ending the turn discards both queued combats.
    let mut discard = GameRunner::from_state(runner.state().clone());
    priority(&mut discard, P0);
    for _ in 0..6 {
        discard
            .state_mut()
            .add_mana_to_pool(
                P0,
                ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]),
            )
            .unwrap();
    }
    discard.cast(stop).resolve();
    assert_eq!(discard.state().objects[&stop].zone, Zone::Exile);
    assert!(discard.state().extra_phases.is_empty());
    assert_eq!(bindings(&discard, older) + bindings(&discard, newer), 0);

    // CR 500.8: exercise the turn boundary independently of schedule discard.
    let mut boundary = GameRunner::from_state(runner.state().clone());
    engine::game::turns::start_next_turn(boundary.state_mut(), &mut Vec::new());
    assert!(boundary.state().extra_phases.is_empty());
    assert_eq!(boundary.state().current_added_combat, None);
    assert_eq!(bindings(&boundary, older) + bindings(&boundary, newer), 0);

    next_combat(&mut runner);
    bound(&runner, &[angel]);
    runner
        .declare_attackers(&[(angel, AttackTarget::Player(P2))])
        .unwrap();
    advance(&mut runner, Phase::BeginCombat);
    assert_eq!(bindings(&runner, newer), 0);
    assert_eq!(bindings(&runner, older), 2);
    next_combat(&mut runner);
    assert_eq!(runner.state().current_added_combat, Some(older));
    bound(&runner, &[bear]);
}

// CR 508.1d: no requirement forces a payment or an illegal attack.
#[test]
fn no_free_defender_allows_an_empty_declaration() {
    let db = shared_card_db().unwrap();
    for players in [2, 3] {
        let mut scenario = setup(players);
        let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
        let angel = scenario.add_real_card(P1, "Serra Angel", Zone::Battlefield, db);
        if players == 3 {
            scenario.add_real_card(P2, "Propaganda", Zone::Battlefield, db);
        }
        let (mut runner, spell) = begin(scenario, &[bear, angel]);
        let id = gambit(&mut runner, spell);
        next_combat(&mut runner);
        assert_eq!(bindings(&runner, id), 4);
        for attacker in [bear, angel] {
            assert!(!runner.state().objects[&attacker].tapped);
            assert!(!legal(&runner, &[(attacker, AttackTarget::Player(P0))]));
            if players == 3 {
                assert!(compute_attack_tax(
                    runner.state(),
                    &[(attacker, AttackTarget::Player(P2))]
                )
                .is_some());
            }
        }
        runner.declare_attackers(&[]).unwrap();
    }
}

// CR 506.3 + CR 508.1c: a protected battle is a distinct defender.
#[test]
fn attacking_a_battle_satisfies_the_requirement() {
    let db = shared_card_db().unwrap();
    let mut scenario = setup(2);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let siege = scenario.add_real_card(P1, "Invasion of Zendikar", Zone::Battlefield, db);
    let (mut runner, spell) = begin(scenario, &[bear]);
    assert_eq!(runner.state().objects[&siege].protector(), Some(P0));
    gambit(&mut runner, spell);
    next_combat(&mut runner);
    assert!(!legal(&runner, &[]));
    runner
        .declare_attackers(&[(bear, AttackTarget::Battle(siege))])
        .unwrap();
}

// CR 122.1d + CR 608.2h: even a prevented untap leaves the attacker
// among "those creatures". A subsequent untap makes the requirement observable.
#[test]
fn stun_replaces_untapping_without_changing_membership() {
    let db = shared_card_db().unwrap();
    let mut scenario = setup(3);
    scenario.with_library_top(P0, &["Island"]);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let stasis = scenario.add_real_card(P0, "Cryogenic Stasis", Zone::Hand, db);
    let vitalize = scenario.add_real_card(P1, "Vitalize", Zone::Hand, db);
    let (mut runner, spell) = begin(scenario, &[bear]);
    cast(
        &mut runner,
        P0,
        stasis,
        ManaType::Blue,
        2,
        Some(TargetRef::Object(bear)),
    );
    let id = gambit(&mut runner, spell);
    assert!(runner.state().objects[&bear].tapped);
    assert_eq!(bindings(&runner, id), 2);
    cast(&mut runner, P1, vitalize, ManaType::Green, 1, None);
    next_combat(&mut runner);
    bound(&runner, &[bear]);
}

// CR 508.1d: eligibility is tested when declaring attackers.
#[test]
fn tapping_a_removed_creature_before_the_window_excuses_it() {
    let db = shared_card_db().unwrap();
    let mut scenario = setup(3);
    scenario.with_library_top(P0, &["Island"]);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let angel = scenario.add_real_card(P1, "Serra Angel", Zone::Battlefield, db);
    let stasis = scenario.add_real_card(P0, "Cryogenic Stasis", Zone::Hand, db);
    let (mut runner, spell) = begin(scenario, &[bear, angel]);
    gambit(&mut runner, spell);
    assert!(!runner.state().objects[&bear].tapped);
    cast(
        &mut runner,
        P0,
        stasis,
        ManaType::Blue,
        2,
        Some(TargetRef::Object(bear)),
    );
    next_combat(&mut runner);
    assert!(runner.state().objects[&bear].tapped);
    bound(&runner, &[angel]);
    runner
        .declare_attackers(&[(angel, AttackTarget::Player(P2))])
        .unwrap();
}

// CR 400.7: the returned Goblin has haste and neither old grant.
#[test]
fn returned_attacker_is_free() {
    let db = shared_card_db().unwrap();
    let mut scenario = setup(3);
    let goblin = scenario.add_real_card(P1, "Raging Goblin", Zone::Battlefield, db);
    let blink = scenario.add_real_card(P1, "Cloudshift", Zone::Hand, db);
    let (mut runner, spell) = begin(scenario, &[goblin]);
    let id = gambit(&mut runner, spell);
    assert_eq!(bindings(&runner, id), 2);
    cast(
        &mut runner,
        P1,
        blink,
        ManaType::White,
        1,
        Some(TargetRef::Object(goblin)),
    );
    next_combat(&mut runner);
    free(&runner, &[goblin]);
}

// CR 614.10a: selecting a combat is not beginning it. No printed card
// optionally skips a phase beginning (False Peace is mandatory), so only
// the optional replacement is synthetic.
#[test]
fn parked_combat_opens_only_when_the_skip_is_declined() {
    let db = shared_card_db().unwrap();
    let mut scenario = setup(3);
    let bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let (mut runner, spell) = begin(scenario, &[bear]);
    let id = gambit(&mut runner, spell);
    advance(&mut runner, Phase::EndCombat);
    let replacement = ReplacementDefinition::new(ReplacementEvent::BeginPhase)
        .mode(ReplacementMode::Optional { decline: None });
    let object = runner.state_mut().objects.get_mut(&bear).unwrap();
    object.base_replacement_definitions = std::sync::Arc::new(vec![replacement.clone()]);
    object.replacement_definitions = vec![replacement].into();
    for _ in 0..3 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ReplacementChoice { .. }
    ));
    assert_eq!(runner.state().phase, Phase::EndCombat);
    assert_eq!(runner.state().current_added_combat, None);
    assert_eq!(bindings(&runner, id), 2);
    assert!(runner.state().extra_phases.is_empty());

    assert!(!engine::game::combat::creature_must_attack(
        runner.state(),
        bear
    ));
    let mut skip = GameRunner::from_state(runner.state().clone());
    skip.act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    assert_eq!(skip.state().current_added_combat, None);
    assert_eq!(skip.state().turn_number, runner.state().turn_number);
    assert_eq!(bindings(&skip, id), 0);

    runner
        .act(GameAction::ChooseReplacement { index: 1 })
        .unwrap();
    assert_eq!(runner.state().phase, Phase::BeginCombat);
    assert_eq!(runner.state().current_added_combat, Some(id));
    let object = runner.state_mut().objects.get_mut(&bear).unwrap();
    object.base_replacement_definitions = Default::default();
    object.replacement_definitions = Default::default();
    next_combat(&mut runner);
    bound(&runner, &[bear]);
}
