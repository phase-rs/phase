//! Protection from a typed object quality: "protection from non-Spirit
//! creatures", "from God creatures", "from legendary creatures", "from snow",
//! "from non-Human creatures".
//!
//! CR 702.16a: protection from a quality is protection from every object with
//! that quality. CR 702.16f: a creature with protection from a quality can't be
//! blocked by creatures with it; CR 702.16b: it can't be the target of spells or
//! abilities from sources with it. These printed cards' qualities used to stay
//! the parser's raw `ProtectionTarget::CardType(<text>)` catch-all, which the
//! matcher cannot read, so each card protected from nothing. They now lower to a
//! typed `ProtectionTarget::Filter` the matcher reads from the protection source.
//!
//! Every witness drives the public actions of printed cards from the committed
//! card fixture (`add_real_card`): attackers are declared, blockers are offered
//! by the engine's `DeclareBlockers` prompt (actor and options asserted), an
//! illegal block is refused, a legal one is accepted; one witness activates a
//! targeted ability and asserts the `TargetSelection` prompt's legal targets
//! (CR 702.16b). A control run
//! with the same blockers against an unprotected attacker proves each exclusion
//! comes from the protection and not from the blocker.

use std::collections::HashMap;

use engine::game::combat::AttackTarget;
use engine::game::mana_abilities::is_mana_ability;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

/// The prompt P1 gets after P0 attacks: which of P1's creatures the engine
/// offers as a blocker for which attacker.
fn block_options(runner: &GameRunner) -> HashMap<ObjectId, Vec<ObjectId>> {
    let WaitingFor::DeclareBlockers {
        player,
        valid_block_targets,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "P0's attack must open the declare-blockers prompt, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P1, "the defending player declares blockers");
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
/// offered it as a blocker of the attacker. `before_combat` runs in P0's first
/// main phase with the runner (a spell to cast, say).
fn who_may_block(
    attacker_name: &str,
    blockers: &[&str],
    spells_in_hand: &[&str],
    before_combat: impl FnOnce(&mut GameRunner, &[ObjectId]),
) -> (Vec<bool>, GameRunner, ObjectId, Vec<ObjectId>) {
    let Some(db) = shared_card_db() else {
        panic!("the committed integration card fixture is required");
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let attacker = scenario.add_real_card(P0, attacker_name, Zone::Battlefield, db);
    for _ in 0..2 {
        scenario.add_real_card(P0, "Plains", Zone::Battlefield, db);
    }
    let spells: Vec<ObjectId> = spells_in_hand
        .iter()
        .map(|name| scenario.add_real_card(P0, name, Zone::Hand, db))
        .collect();
    let blocker_ids: Vec<ObjectId> = blockers
        .iter()
        .map(|name| scenario.add_real_card(P1, name, Zone::Battlefield, db))
        .collect();
    let mut runner = scenario.build();
    // CR 702.73a + CR 205.3m: Changeling grants every creature type.
    // GameScenario skips deck hydration, so seed its registry from the fixture DB.
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    runner.state_mut().layers_dirty.mark_full();
    before_combat(&mut runner, &spells);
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
    let options = block_options(&runner);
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
fn assert_protection_from_blockers(
    protected: &str,
    control: &str,
    blockers: &[(&str, bool)],
    spells_in_hand: &[&str],
    before_combat: impl Fn(&mut GameRunner, &[ObjectId]) + Copy,
) {
    let names: Vec<&str> = blockers.iter().map(|(name, _)| *name).collect();

    let (control_options, mut control_runner, control_attacker, control_blockers) =
        who_may_block(control, &names, &[], |_, _| {});
    assert_eq!(
        control_options,
        vec![true; names.len()],
        "reach guard: {control} has no protection, so every listed creature may block it"
    );
    control_runner
        .declare_blockers(&[(control_blockers[0], control_attacker)])
        .expect("an unprotected attacker may be blocked");

    let (options, mut runner, attacker, blocker_ids) =
        who_may_block(protected, &names, spells_in_hand, before_combat);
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
fn harbinger_of_spring_refuses_non_spirit_blockers() {
    // "Protection from non-Spirit creatures" (keyword line). Spectral Sailor is
    // a Spirit Pirate; Mistwalker is a Changeling (every creature type, CR
    // 702.73a) and so counts as a Spirit (CR 205.3m); Grizzly Bears is no Spirit.
    assert_protection_from_blockers(
        "Harbinger of Spring",
        "Grizzly Bears",
        &[
            ("Grizzly Bears", false),
            ("Spectral Sailor", true),
            ("Mistwalker", true),
        ],
        &[],
        |_, _| {},
    );
}

#[test]
fn sigrid_refuses_god_blockers() {
    // "First strike, protection from God creatures". Hazoret the Fervent is a
    // God creature that is always a creature (a devotion God could be built
    // only by seeding five blue permanents).
    assert_protection_from_blockers(
        "Sigrid, God-Favored",
        "Grizzly Bears",
        &[("Hazoret the Fervent", false), ("Grizzly Bears", true)],
        &[],
        |_, _| {},
    );
}

#[test]
fn sigrid_can_be_blocked_by_a_changeling_that_became_a_bear() {
    let (options, mut unchanged, attacker, blockers) = who_may_block(
        "Sigrid, God-Favored",
        &["Mistwalker", "Grizzly Bears"],
        &[],
        |_, _| {},
    );
    assert_eq!(options, [false, true], "Changeling makes Mistwalker a God");
    unchanged
        .declare_blockers(&[(blockers[0], attacker)])
        .expect_err("Mistwalker is a God and cannot block Sigrid");

    // CR 205.1a + CR 613.3: Unnatural Selection replaces the creature types
    // defined by Changeling without removing the ability.
    let (options, mut runner, attacker, blockers) = who_may_block(
        "Sigrid, God-Favored",
        &["Mistwalker", "Grizzly Bears"],
        &["Unnatural Selection"],
        |runner, spells| {
            for mana in [ManaType::Blue, ManaType::Colorless, ManaType::Colorless] {
                let _ = runner
                    .state_mut()
                    .add_mana_to_pool(P0, ManaUnit::new(mana, ObjectId(0), false, vec![]));
            }
            let selection = spells[0];
            runner
                .cast(selection)
                .resolve()
                .assert_zone(&[selection], Zone::Battlefield);
            let mistwalker = runner
                .state()
                .battlefield
                .iter()
                .copied()
                .find(|id| runner.state().objects[id].name == "Mistwalker")
                .expect("the scenario has a Mistwalker");
            runner
                .activate(selection, 0)
                .target_object(mistwalker)
                .choose_option("Bear")
                .resolve();
        },
    );
    let mistwalker = &runner.state().objects[&blockers[0]];
    assert!(mistwalker.has_keyword(&Keyword::Changeling));
    assert_eq!(mistwalker.card_types.subtypes, ["Bear"]);
    assert_eq!(options, [true, true]);
    runner
        .declare_blockers(&[(blockers[0], attacker)])
        .expect("Mistwalker is no longer a God and can block Sigrid");
}

#[test]
fn tsabo_tavoc_refuses_legendary_blockers() {
    // "First strike, protection from legendary creatures": the supertype
    // (CR 205.4a) is read live from the blocker.
    assert_protection_from_blockers(
        "Tsabo Tavoc",
        "Grizzly Bears",
        &[("Hazoret the Fervent", false), ("Grizzly Bears", true)],
        &[],
        |_, _| {},
    );
}

#[test]
fn ronom_hulk_refuses_snow_blockers() {
    // "Protection from snow": a quality that is only a supertype (CR 205.4g).
    assert_protection_from_blockers(
        "Ronom Hulk",
        "Grizzly Bears",
        &[("Icehide Troll", false), ("Grizzly Bears", true)],
        &[],
        |_, _| {},
    );
}

/// `attacker` (P0) is blocked by `blocker` (P1) and combat damage is dealt; returns the
/// damage marked on the blocker afterwards.
fn damage_marked_on_blocker(attacker_name: &str, blocker_name: &str) -> u32 {
    let (may_block, mut runner, attacker, blockers) =
        who_may_block(attacker_name, &[blocker_name], &[], |_, _| {});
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
    runner.state().objects[&blockers[0]].damage_marked
}

#[test]
fn ronom_hulk_takes_no_combat_damage_from_a_snow_creature() {
    // CR 702.16e: damage that would be dealt to a permanent by a source with the
    // quality is prevented. Icehide Troll is a Snow Creature; Grizzly Bears is the
    // control that the same blocker does take damage from a creature without it.
    assert_eq!(
        damage_marked_on_blocker("Grizzly Bears", "Ronom Hulk"),
        2,
        "control: an ordinary 2/2 attacker deals its damage to the blocking Hulk"
    );
    assert_eq!(
        damage_marked_on_blocker("Icehide Troll", "Ronom Hulk"),
        0,
        "protection from snow prevents the snow attacker's combat damage"
    );
}

#[test]
fn spare_from_evil_grants_protection_from_non_humans_to_each_creature() {
    // "Creatures you control gain protection from non-Human creatures until end
    // of turn." Thalia's Lieutenant is a Human Soldier: a Human in addition to
    // other types is not a non-Human creature (the card's ruling), and Mistwalker
    // is a Changeling, so both may block. Runeclaw Bear is no Human.
    assert_protection_from_blockers(
        "Grizzly Bears",
        "Grizzly Bears",
        &[
            ("Runeclaw Bear", false),
            ("Thalia's Lieutenant", true),
            ("Mistwalker", true),
        ],
        &["Spare from Evil"],
        |runner, spells| {
            runner.cast(spells[0]).resolve();
        },
    );
}

#[test]
fn harbinger_of_spring_cannot_be_targeted_by_a_non_spirit_creature() {
    // CR 702.16b: "Protection from non-Spirit creatures" — a creature that is no
    // Spirit may not target Harbinger of Spring. Prodigal Sorcerer ("{T}: This
    // creature deals 1 damage to any target.") is a Wizard; the same activation
    // may still target an unprotected creature and the player.
    let Some(db) = shared_card_db() else {
        panic!("the committed integration card fixture is required");
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let harbinger = scenario.add_real_card(P0, "Harbinger of Spring", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let sorcerer = scenario.add_real_card(P1, "Prodigal Sorcerer", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.auto_advance_to_main_phase();
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes priority");
    let WaitingFor::Priority { player } = runner.state().waiting_for else {
        panic!(
            "P1 must receive priority, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P1);
    runner
        .act(GameAction::ActivateAbility {
            source_id: sorcerer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Sorcerer's ability may be activated");
    let WaitingFor::TargetSelection {
        player,
        target_slots,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "activating a targeted ability must open target selection, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P1, "the activating player announces the target");
    assert_eq!(
        target_slots.len(),
        1,
        "Prodigal Sorcerer has one target slot"
    );
    let offered = &target_slots[0].legal_targets;
    assert!(
        !offered.contains(&TargetRef::Object(harbinger)),
        "protection from non-Spirit creatures: the Sorcerer may not target Harbinger, offered {offered:?}"
    );
    assert!(
        offered.contains(&TargetRef::Object(bear)),
        "control: an unprotected creature is offered, {offered:?}"
    );
    assert!(
        offered.contains(&TargetRef::Player(P0)),
        "control: the player is offered, {offered:?}"
    );
}

#[test]
fn harbinger_of_spring_can_be_hit_by_a_sorcerer_that_died_as_a_spirit() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let selection = scenario.add_real_card(P0, "Unnatural Selection", Zone::Battlefield, db);
    let sorcerer = scenario.add_real_card(P0, "Prodigal Sorcerer", Zone::Battlefield, db);
    let harbinger = scenario.add_real_card(P1, "Harbinger of Spring", Zone::Battlefield, db);
    let murder = scenario.add_real_card(P1, "Murder", Zone::Hand, db);
    scenario.with_mana_pool(
        P1,
        vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]); 3],
    );
    scenario.with_mana_pool(
        P0,
        vec![ManaUnit::new(
            ManaType::Colorless,
            ObjectId(0),
            false,
            vec![],
        )],
    );
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    runner
        .activate(selection, 0)
        .target_object(sorcerer)
        .choose_option("Spirit")
        .resolve();
    assert_eq!(
        runner.state().objects[&sorcerer].card_types.subtypes,
        ["Spirit"]
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: sorcerer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Sorcerer can activate its ability");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(harbinger)),
        })
        .expect("a Spirit can target Harbinger despite protection from non-Spirit creatures");
    assert_eq!(runner.state().stack.len(), 1);

    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    runner.cast(murder).target_object(sorcerer).commit();
    assert_eq!(runner.state().stack.len(), 2);
    runner.resolve_top();
    assert_eq!(runner.state().objects[&sorcerer].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&harbinger].zone, Zone::Battlefield);
    assert_eq!(runner.state().stack.len(), 1);

    // CR 608.2b + CR 608.2h: Revalidation and damage use the departed
    // Sorcerer's last-known types, not its printed graveyard types.
    runner.resolve_top();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&harbinger].zone, Zone::Graveyard);
}

#[test]
fn protection_stops_an_ability_whose_source_exiled_itself_from_hand() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    for response in [None, Some("Spare from Evil"), Some("Stave Off")] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = scenario.add_real_card(P0, "Spara's Adjudicators", Zone::Hand, db);
        let arbor = scenario.add_real_card(P1, "Dryad Arbor", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
        let spell = response.map(|name| scenario.add_real_card(P1, name, Zone::Hand, db));
        scenario.with_mana_pool(
            P0,
            vec![ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]); 2],
        );
        scenario.with_mana_pool(
            P1,
            vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![]); 2],
        );
        let mut runner = scenario.build();
        let mana_ability_count = |runner: &GameRunner| {
            runner.state().objects[&arbor]
                .abilities
                .iter()
                .filter(|ability| is_mana_ability(ability))
                .count()
        };
        let before = mana_ability_count(&runner);
        let ability_index = runner.state().objects[&source]
            .abilities
            .iter()
            .position(|ability| ability.activation_zone == Some(Zone::Hand))
            .expect("Adjudicators can activate from hand");
        runner
            .act(GameAction::ActivateAbility {
                source_id: source,
                ability_index,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("announce the ability");
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(arbor)),
            })
            .expect("Dryad Arbor is a legal target before gaining protection");
        assert_eq!(runner.state().objects[&source].zone, Zone::Exile);
        assert_eq!(runner.state().stack.len(), 1);

        if let Some(spell) = spell {
            runner.act(GameAction::PassPriority).expect("P0 passes");
            let cast = runner.cast(spell);
            if response == Some("Stave Off") {
                cast.target_object(arbor).commit();
                runner.resolve_top();
                runner
                    .act(GameAction::ChooseOption {
                        choice: "Blue".to_owned(),
                    })
                    .expect("choose protection from blue");
            } else {
                cast.commit();
                runner.resolve_top();
            }
            assert_eq!(runner.state().stack.len(), 1);
            assert!(runner.state().objects[&arbor]
                .keywords
                .iter()
                .any(|keyword| matches!(keyword, Keyword::Protection(_))));
        }

        // CR 608.2b + CR 702.16b: the sole target is now illegal against
        // the last-known source (a blue non-Human creature).
        runner.resolve_top();
        assert_settled(&runner);
        assert_eq!(
            mana_ability_count(&runner),
            before + usize::from(spell.is_none()),
            "unexpected mana ability grant after {response:?}"
        );
    }
}
