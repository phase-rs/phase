//! Void Winnower checks the mana value of an opponent's prospective blocker
//! or spell, including the announced X for spells with `{X}` in their costs.
//!
//! Void Winnower (verbatim Oracle): "Your opponents can't cast spells with even
//! mana values. (Zero is even.) / Your opponents can't block with creatures with
//! even mana values."
//!
//! CR 601.3a: "If an effect prohibits a player from casting a spell with certain
//! qualities, that player may consider any choices to be made during that
//! spell's proposal that may cause those qualities to change." Its own example
//! is this card and Rolling Thunder ({X}{R}{R}): the opponent may BEGIN to cast
//! it because a chosen X may make its mana value odd. CR 202.3e: X is the
//! announced value while the spell is on the stack (a spell being cast is on the
//! stack, CR 601.2a). CR 601.6: a spell its caster may no longer cast once its
//! proposal is complete is an illegal cast.
//!
//! So the two directions the casting pipeline must get right:
//! - Rolling Thunder: X = 0 gives mana value 2 (even), yet the cast may begin,
//!   and an odd announced X (mana value odd) is a legal cast.
//! - Fireball ({X}{R}): X = 0 gives mana value 1 (odd), so the cast begins, but
//!   an announced X that makes the mana value even is not a legal announcement.
//!
//! Both casting and combat use public actions and a live parse of the printed text.

use engine::game::combat::{AttackTarget, CombatRequirement};
use engine::game::engine::EngineError;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones;
use engine::types::ability::{CardPlayMode, CastingPermission, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::mana::{parse_mtgjson_mana_cost, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::statics::CastFrequency;
use engine::types::zones::{EtbTapState, Zone};
use engine::types::{Duration, PlayerId};

const VOID_WINNOWER_ORACLE: &str =
    "Your opponents can't cast spells with even mana values. (Zero is even.)\n\
     Your opponents can't block with creatures with even mana values.";
const ROLLING_THUNDER_ORACLE: &str =
    "Rolling Thunder deals X damage divided as you choose among any number of targets.";
const FIREBALL_ORACLE: &str =
    "This spell costs {1} more to cast for each target beyond the first.\n\
     Fireball deals X damage divided evenly, rounded down, among any number of targets.";

fn winnower_board(controller: PlayerId) -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let source = scenario
        .add_creature_from_oracle(P0, "Void Winnower", 11, 9, VOID_WINNOWER_ORACLE)
        .with_subtypes(vec!["Eldrazi"])
        .with_mana_cost(parse_mtgjson_mana_cost("{9}"))
        .controlled_by(controller)
        .id();
    (scenario, source)
}

fn scenario_with_winnower(controller: PlayerId) -> GameScenario {
    winnower_board(controller).0
}

fn red_pool(amount: usize) -> Vec<ManaUnit> {
    (0..amount)
        .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
        .collect()
}

/// Rolling Thunder ({X}{R}{R}) in P0's hand, with `pool` red mana.
fn rolling_thunder(scenario: &mut GameScenario, pool: usize) -> ObjectId {
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Rolling Thunder", false, ROLLING_THUNDER_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Red, ManaCostShard::Red],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(P0, red_pool(pool));
    spell
}

/// Fireball ({X}{R}) in P0's hand, with `pool` red mana.
fn fireball(scenario: &mut GameScenario, pool: usize) -> ObjectId {
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Fireball", false, FIREBALL_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Red],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(P0, red_pool(pool));
    spell
}

fn cast(runner: &mut GameRunner, spell: ObjectId) -> Result<(), EngineError> {
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: CardId(spell.0),
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .map(|_| ())
}

#[test]
fn void_winnower_restricts_opposing_blockers_by_mana_value_and_controller() {
    for controller in [P0, P1] {
        let (mut scenario, source) = winnower_board(controller);
        let attacker = scenario
            .add_creature(P0, "Centaur Courser", 3, 3)
            .with_subtypes(vec!["Centaur", "Warrior"])
            .with_mana_cost(parse_mtgjson_mana_cost("{2}{G}"))
            .id();
        let memnite = scenario
            .add_creature(P1, "Memnite", 1, 1)
            .as_artifact_creature()
            .with_subtypes(vec!["Construct"])
            .with_mana_cost(parse_mtgjson_mana_cost("{0}"))
            .id();
        let bears = scenario
            .add_creature(P0, "Grizzly Bears", 2, 2)
            .controlled_by(P1)
            .with_subtypes(vec!["Bear"])
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
            .id();
        let lions = scenario
            .add_creature(P1, "Savannah Lions", 2, 1)
            .with_subtypes(vec!["Cat"])
            .with_mana_cost(parse_mtgjson_mana_cost("{W}"))
            .id();
        let mut runner = scenario.build();
        runner.advance_to_combat();
        // CR 508.1a: only Courser attacks, so the restriction cannot rely on Winnower attacking.
        assert!(
            matches!(
                runner.state().waiting_for,
                WaitingFor::DeclareAttackers { player: P0, .. }
            ),
            "expected P0 to declare attackers, got {:?}",
            runner.state().waiting_for
        );
        runner
            .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
            .expect("Courser can attack P1 alone");
        // CR 508.2 + CR 117.4: pass the post-attack priority window, starting
        // with P0. Calling advance_to_phase here re-enters the attacker prompt.
        for player in [P0, P1] {
            assert_eq!(
                runner.state().waiting_for,
                WaitingFor::Priority { player },
                "after Courser attacks, Winnower controlled by {controller:?}"
            );
            runner
                .act(GameAction::PassPriority)
                .expect("pass priority after declaring Courser");
        }
        let WaitingFor::DeclareBlockers {
            player: P1,
            valid_block_targets,
            valid_blocker_ids,
            blocker_constraints,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected P1 to declare blockers with Winnower controlled by {controller:?}, got {:?} in {:?}",
                runner.state().waiting_for,
                runner.state().phase
            );
        };

        // CR 109.5 + CR 202.3: use current control and battlefield mana values, not ownership.
        let objects = &runner.state().objects;
        assert_eq!(
            (objects[&source].owner, objects[&source].controller),
            (P0, controller)
        );
        assert_eq!(objects[&source].effective_mana_value(), 9);
        for (id, owner, mv) in [(memnite, P1, 0), (bears, P0, 2), (lions, P1, 1)] {
            let obj = &objects[&id];
            assert_eq!(
                (obj.owner, obj.controller, obj.effective_mana_value()),
                (owner, P1, mv)
            );
            assert!(!obj.tapped);
        }

        // CR 509.1a + CR 509.1b: an opponent may block with Lions or decline.
        // Winnower's controller may block with the even Bears or Winnower itself.
        let choices = if controller == P0 {
            assert_eq!(valid_block_targets.get(&lions), Some(&vec![attacker]));
            assert_eq!(valid_blocker_ids.as_slice(), &[lions]);
            for id in [memnite, bears] {
                assert_eq!(valid_block_targets.get(&id), None, "even blocker {id:?}");
                assert_eq!(
                    blocker_constraints.get(&id),
                    Some(&CombatRequirement::CantBlock {
                        sources: vec![source]
                    }),
                    "Winnower must prohibit {id:?}"
                );
            }
            // CR 509.1: illegal declarations leave P1 at the same choice, with no block committed.
            let prompt = runner.state().waiting_for.clone();
            for id in [memnite, bears] {
                let err = runner
                    .declare_blockers(&[(id, attacker)])
                    .expect_err("Winnower must prevent an opposing even blocker");
                let EngineError::InvalidAction(reason) = err else {
                    panic!("expected an illegal block by {id:?}, got {err:?}");
                };
                assert_eq!(reason, format!("{id:?} can't block"));
                assert_eq!(runner.state().waiting_for, prompt, "after rejecting {id:?}");
                let combat = runner.state().combat.as_ref().expect("still in combat");
                assert!(combat.blockers_declared_by.is_empty());
                assert!(combat.declared_block_pairs.is_empty());
                assert!(combat.blocker_assignments.is_empty());
                assert!(!combat.attackers[0].blocked);
            }
            [Some(lions), None]
        } else {
            for id in [bears, source] {
                assert!(
                    valid_blocker_ids.contains(&id),
                    "missing legal blocker {id:?}"
                );
                assert_eq!(
                    valid_block_targets.get(&id),
                    Some(&vec![attacker]),
                    "blocker {id:?}"
                );
            }
            [Some(bears), Some(source)]
        };

        // Replay each legal choice independently from the actual declaration prompt.
        for blocker in choices {
            let mut branch = GameRunner::from_state(runner.state().clone());
            let pair = blocker.map(|id| (id, attacker));
            branch.declare_blockers(pair.as_slice()).unwrap_or_else(|err| {
                panic!("P1's legal declaration {pair:?} failed with Winnower controlled by {controller:?}: {err:?}")
            });
            // CR 509.1g + CR 509.1h: the chosen block determines whether Courser is blocked.
            let state = branch.state();
            let combat = state.combat.as_ref().unwrap();
            assert_eq!(combat.blockers_declared_by, [P1]);
            assert_eq!(combat.declared_block_pairs.as_slice(), pair.as_slice());
            assert_eq!(combat.blocker_assignments.len(), blocker.as_slice().len());
            if let Some(id) = blocker {
                assert_eq!(combat.blocker_assignments.get(&attacker), Some(&vec![id]));
            }
            assert_eq!(combat.attackers.len(), 1);
            assert_eq!(combat.attackers[0].object_id, attacker);
            assert_eq!(combat.attackers[0].blocked, blocker.is_some());
            // CR 509.2: with no triggers, priority returns to the active player.
            assert!(state.stack.is_empty());
            assert_eq!(
                state.waiting_for,
                WaitingFor::Priority { player: P0 },
                "after P1 declared {pair:?}"
            );
        }
    }
}

#[test]
fn void_winnower_stops_only_opponents_even_creature_spells() {
    for (name, power, toughness, subtype, cost, mv) in [
        ("Memnite", 1, 1, "Construct", "{0}", 0_u32),
        ("Grizzly Bears", 2, 2, "Bear", "{1}{G}", 2),
        ("Savannah Lions", 2, 1, "Cat", "{W}", 1),
    ] {
        for controller in [P1, P0] {
            let mut scenario = scenario_with_winnower(controller);
            let mut creature = scenario.add_creature_to_hand(P0, name, power, toughness);
            if name == "Memnite" {
                creature.as_artifact_creature();
            }
            let spell = creature
                .with_subtypes(vec![subtype])
                .with_mana_cost(parse_mtgjson_mana_cost(cost))
                .id();
            scenario.with_mana_pool(
                P0,
                vec![
                    ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]),
                    ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]),
                ],
            );
            let mut runner = scenario.build();
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
            assert_eq!(runner.state().objects[&spell].effective_mana_value(), mv);
            // CR 601.3 + CR 109.5: only an opponent is barred from proposing the even spells.
            if controller == P1 && mv.is_multiple_of(2) {
                let err = cast(&mut runner, spell).unwrap_err();
                assert!(matches!(err, EngineError::ActionNotAllowed(reason)
                    if reason == "A static ability prevents you from casting this spell"));
                assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
            } else {
                // CR 608.3a: the permitted creature spell resolves onto the battlefield.
                runner
                    .cast(spell)
                    .resolve()
                    .assert_zone(&[spell], Zone::Battlefield);
            }
            assert!(runner.state().pending_cast.is_none());
            assert!(runner.state().stack.is_empty());
            assert!(matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player: P0 }
            ));
        }
    }
}

fn assert_choose_x(runner: &GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ChooseXValue { player, .. } if player == P0
        ),
        "the cast must reach P0's X announcement, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 601.2c-d + CR 601.2h: target P1 alone with the whole X, pay, and resolve.
/// Returns P1's life after resolution.
fn target_p1_and_resolve(runner: &mut GameRunner, spell: ObjectId) -> i32 {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ),
        "after a legal X the cast must reach target selection, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P1 is a legal target");
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget { target: None })
            .expect("finishing the optional target slots should succeed");
    }
    if let WaitingFor::DistributeAmong { total, targets, .. } = runner.state().waiting_for.clone() {
        runner
            .act(GameAction::DistributeAmong {
                distribution: targets.into_iter().map(|t| (t, total)).collect(),
            })
            .expect("assigning the whole X to the single target should succeed");
    }
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == spell),
        "the legally announced spell must be cast onto the stack"
    );
    runner.resolve_top();
    assert!(runner.state().stack.is_empty(), "the spell must resolve");
    runner.life(P1)
}

/// CR 601.3a (its own example) + CR 202.3e: Rolling Thunder at X = 0 has mana
/// value 2, so a proposal read at X = 0 refuses it outright. The opponent may
/// begin the cast because an odd mana value is reachable; an even announced X
/// (X = 0 → 2, X = 2 → 4) is refused at the announcement, and X = 1 (mana
/// value 3, odd) is cast and resolves.
#[test]
fn rolling_thunder_odd_x_is_castable_under_void_winnower() {
    let mut scenario = scenario_with_winnower(P1);
    let spell = rolling_thunder(&mut scenario, 5);
    let mut runner = scenario.build();
    let life_before = runner.life(P1);

    cast(&mut runner, spell).expect(
        "CR 601.3a: the opponent may begin to cast Rolling Thunder — a chosen X can make its \
         mana value odd",
    );
    assert_choose_x(&runner);

    for even_x in [0, 2] {
        let err = runner
            .act(GameAction::ChooseX { value: even_x })
            .expect_err("an X that makes Rolling Thunder's mana value even must be refused");
        assert!(
            format!("{err:?}").contains("prevents you from casting"),
            "X={even_x} must be refused by the prohibition, not by payability: {err:?}"
        );
        assert_choose_x(&runner);
    }

    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("X=1 gives mana value 3 (odd), a legal announcement");
    let life_after = target_p1_and_resolve(&mut runner, spell);
    assert_eq!(
        life_after,
        life_before - 1,
        "Rolling Thunder with X=1 deals 1 damage to its target"
    );
}

/// CR 601.6 + CR 202.3e: Fireball at X = 0 has mana value 1 (odd), so the
/// proposal check admits it. X = 1 makes its mana value 2 (even): the announced
/// spell is one Void Winnower forbids, so that announcement is refused. X = 2
/// (mana value 3) is the legal control and resolves for 2.
#[test]
fn fireball_even_resulting_mana_value_is_refused_under_void_winnower() {
    let mut scenario = scenario_with_winnower(P1);
    let spell = fireball(&mut scenario, 5);
    let mut runner = scenario.build();
    let life_before = runner.life(P1);

    cast(&mut runner, spell).expect("Fireball at X=0 has odd mana value 1; the cast may begin");
    assert_choose_x(&runner);

    let err = runner
        .act(GameAction::ChooseX { value: 1 })
        .expect_err("X=1 gives Fireball mana value 2 (even) — an illegal cast under Void Winnower");
    assert!(
        format!("{err:?}").contains("prevents you from casting"),
        "X=1 must be refused by the prohibition: {err:?}"
    );
    assert_choose_x(&runner);
    assert!(
        runner
            .state()
            .pending_cast
            .as_ref()
            .is_some_and(|pending| pending.object_id == spell && pending.ability.chosen_x.is_none()),
        "the refused announcement must leave the cast awaiting a legal X, with no X locked in"
    );

    runner
        .act(GameAction::ChooseX { value: 2 })
        .expect("X=2 gives mana value 3 (odd), a legal announcement");
    let life_after = target_p1_and_resolve(&mut runner, spell);
    assert_eq!(
        life_after,
        life_before - 2,
        "Fireball with X=2 deals 2 damage to its single target"
    );
}

/// CR 109.5 control: Void Winnower restricts only its controller's opponents, so
/// its controller announces an even-mana-value X freely.
#[test]
fn void_winnower_controller_announces_even_x_freely() {
    let mut scenario = scenario_with_winnower(P0);
    let spell = fireball(&mut scenario, 5);
    let mut runner = scenario.build();
    let life_before = runner.life(P1);

    cast(&mut runner, spell).expect("the controller is never restricted");
    assert_choose_x(&runner);
    runner
        .act(GameAction::ChooseX { value: 1 })
        .expect("the controller may announce X=1 (mana value 2)");
    let life_after = target_p1_and_resolve(&mut runner, spell);
    assert_eq!(life_after, life_before - 1);
}

/// CR 601.6 + CR 601.3a: the proposal admits Rolling Thunder because some X
/// could make it odd, but with only {R}{R} available the sole payable X is 0
/// (mana value 2). No announceable X lets the spell be cast, so the begun cast
/// is rewound instead of offering an X prompt with no legal answer.
#[test]
fn rolling_thunder_with_no_payable_odd_x_is_rewound() {
    let mut scenario = scenario_with_winnower(P1);
    let spell = rolling_thunder(&mut scenario, 2);
    let mut runner = scenario.build();

    let err = cast(&mut runner, spell).expect_err("no payable X makes Rolling Thunder odd");
    assert!(
        format!("{err:?}").contains("No value of X"),
        "the cast must be rewound for want of a legal X: {err:?}"
    );
    assert_eq!(
        runner
            .state()
            .objects
            .get(&spell)
            .expect("spell exists")
            .zone,
        Zone::Hand,
        "a rewound cast leaves Rolling Thunder in hand"
    );
    assert!(runner.state().pending_cast.is_none());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "the caster keeps priority after the rewind, got {:?}",
        runner.state().waiting_for
    );

    // Reach guard: with one more red mana, X=1 is payable and the same cast
    // reaches the X announcement — the rewind above was the parity bound, not a
    // proposal refusal.
    let mut scenario = scenario_with_winnower(P1);
    let spell = rolling_thunder(&mut scenario, 3);
    let mut runner = scenario.build();
    cast(&mut runner, spell).expect("X=1 is payable with {R}{R}{R}");
    assert_choose_x(&runner);
}

/// Mind Spring ({X}{U}{U}, "Draw X cards.") in P0's exile, castable by P0
/// without paying its mana cost.
fn free_mind_spring(scenario: GameScenario) -> (GameRunner, ObjectId) {
    let mut scenario = scenario;
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Mind Spring", false, "Draw X cards.")
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 0,
        })
        .id();
    let mut runner = scenario.build();
    zones::move_to_zone(runner.state_mut(), spell, Zone::Exile, &mut Vec::new());
    runner
        .state_mut()
        .objects
        .get_mut(&spell)
        .expect("spell exists")
        .casting_permissions = vec![CastingPermission::PlayFromExile {
        graveyard_replacement: None,
        provenance: engine::types::ability::PlayFromExileProvenance::Impulse,
        duration: Duration::Permanent,
        granted_to: P0,
        mode: CardPlayMode::Cast,
        frequency: CastFrequency::Unlimited,
        source_id: None,
        invalidation: None,
        source_name: None,
        exiled_by_ability_controller: None,
        mana_spend_permission: None,
        card_filter: None,
        single_use_group: None,
        single_use: false,
        cast_cost_modifier: None,
        alt_ability_cost: None,
        without_paying_mana_cost: true,
        land_enter_tapped: EtbTapState::Unspecified,
        play_window: None,
    }];
    (runner, spell)
}

/// CR 107.3b + CR 601.6 + CR 202.3e: cast without paying its mana cost, Mind
/// Spring's only legal X is 0, so it is a mana-value-2 (even) spell. The
/// proposal admits it (it considers X choices, CR 601.3a), so the announced
/// spell must be re-checked before any cost is paid: the cast is cancelled and
/// Mind Spring never becomes cast. The same free cast with Void Winnower on the
/// caster's own side is the reach guard that the free route itself works.
#[test]
fn x_spell_cast_without_paying_its_mana_cost_is_refused_when_x_zero_is_even() {
    let (mut runner, spell) = free_mind_spring(scenario_with_winnower(P1));
    let err = cast(&mut runner, spell).expect_err(
        "a free Mind Spring (X = 0, mana value 2) is an illegal cast under Void Winnower",
    );
    assert!(
        format!("{err:?}").contains("with the announced X"),
        "the announced spell must be refused by the pre-payment recheck: {err:?}"
    );
    assert!(
        runner.state().stack.iter().all(|entry| entry.id != spell),
        "the refused spell must never be cast"
    );
    assert!(runner.state().pending_cast.is_none());
    assert_eq!(
        runner
            .state()
            .objects
            .get(&spell)
            .expect("spell exists")
            .zone,
        Zone::Exile,
        "the rewound cast leaves Mind Spring in exile"
    );

    // Reach guard: Void Winnower's controller casts the same free spell.
    let (mut runner, spell) = free_mind_spring(scenario_with_winnower(P0));
    cast(&mut runner, spell).expect("the controller's free Mind Spring is legal");
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == spell),
        "the free cast route puts Mind Spring on the stack"
    );
}
