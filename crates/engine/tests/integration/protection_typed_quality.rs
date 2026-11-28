//! Protection from a typed object quality: "protection from non-Spirit
//! creatures", "from God creatures", "from legendary creatures", "from snow".
//!
//! CR 702.16a: protection from a quality is protection from every object with
//! that quality. CR 702.16f: a creature with protection from a quality can't be
//! blocked by creatures with it; CR 702.16b: it can't be the target of spells or
//! abilities from sources with it. These printed cards' qualities used to stay
//! the parser's raw `ProtectionTarget::CardType(<text>)` catch-all, which the
//! matcher cannot read, so each card protected nothing. They now lower to a
//! typed `ProtectionTarget::Filter` the matcher reads from the protection source.
//! Spare from Evil's GRANTED "non-Human creatures" quality is deliberately
//! excluded (fenced): an embedded grant whose source can sit in a hidden zone
//! with no exit last-known information keeps the raw quality, so coverage
//! flags it instead of claiming a protection the matcher cannot evaluate.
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

use engine::database::CardDatabase;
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
use engine::types::player::PlayerId;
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
    for response in [None, Some("Stave Off")] {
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
            runner.cast(spell).target_object(arbor).commit();
            runner.resolve_top();
            runner
                .act(GameAction::ChooseOption {
                    choice: "Blue".to_owned(),
                })
                .expect("choose protection from blue");
            assert_eq!(runner.state().stack.len(), 1);
            assert!(runner.state().objects[&arbor]
                .keywords
                .iter()
                .any(|keyword| matches!(keyword, Keyword::Protection(_))));
        }

        // CR 608.2b + CR 702.16b: the sole target is now illegal against
        // the last-known source (a blue creature).
        runner.resolve_top();
        assert_settled(&runner);
        assert_eq!(
            mana_ability_count(&runner),
            before + usize::from(spell.is_none()),
            "unexpected mana ability grant after {response:?}"
        );
    }
}

/// The Black Market Connections "Hire a Mercenary" token (3/2 colorless
/// Shapeshifter with changeling) created through the printed phase trigger's
/// real mode choice (CR 603.1 + CR 603.3c). Returns the settled runner (P0
/// priority in the precombat main) and the token.
///
/// The board also holds Unnatural Selection and a Grizzly Bears under P0, and
/// Sigrid under P1: the token will block Sigrid on P1's following turn. Giant
/// Growth sits in P0's hand so the damage witness can give the 3/2 Bear enough
/// toughness to survive Sigrid's first-strike damage and hit back.
fn hire_mercenary(db: &CardDatabase) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::Draw);
    scenario.with_library_top(P0, &["Forest", "Island", "Swamp", "Mountain"]);
    scenario.with_library_top(P1, &["Forest", "Island", "Swamp", "Mountain"]);
    scenario.add_real_card(P0, "Black Market Connections", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Unnatural Selection", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Sigrid, God-Favored", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db);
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
            object.is_token && object.zone == Zone::Battlefield && object.name == "Shapeshifter"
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

fn card_in_hand(runner: &GameRunner, name: &str) -> ObjectId {
    runner
        .state()
        .objects
        .values()
        .find(|object| object.name == name && object.zone == Zone::Hand)
        .map(|object| object.id)
        .unwrap_or_else(|| panic!("{name} must be in hand"))
}

/// Pass single-seat priority until `player` holds it (CR 117.3d).
fn pass_priority_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..8 {
        if runner.state().waiting_for == (WaitingFor::Priority { player }) {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("a player passes priority");
    }
    panic!(
        "{player:?} never received priority: {}",
        runner.waiting_for_kind()
    );
}

/// Pass priority one seat at a time to `expected`'s precombat main; seats not
/// under test declare no attackers and no blockers.
fn next_turn(runner: &mut GameRunner, expected: PlayerId) {
    for _ in 0..400 {
        let state = runner.state();
        if state.active_player == expected
            && state.phase == Phase::PreCombatMain
            && matches!(state.waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match &state.waiting_for {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::DeclareAttackers { .. } => {
                runner.declare_attackers(&[]).expect("declare no attackers");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            other => panic!("next_turn: unexpected {other:?}"),
        }
    }
    panic!("{expected:?}'s turn never arrived");
}

/// Attack `defender` with `attacker` and return the declare-blockers offer map.
fn attack_and_block_options(
    runner: &mut GameRunner,
    attacker: ObjectId,
    defender: PlayerId,
) -> HashMap<ObjectId, Vec<ObjectId>> {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(defender))])
        .expect("the active player declares the attack");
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
    block_options(runner, defender)
}

fn assert_changeling_god(runner: &GameRunner, token: ObjectId) {
    let object = &runner.state().objects[&token];
    assert!(
        object.has_keyword(&Keyword::Changeling),
        "the Mercenary token carries Changeling"
    );
    assert_eq!(object.power, Some(3), "printed 3/2");
    assert_eq!(object.toughness, Some(2), "printed 3/2");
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
/// layer pass, so Unnatural Selection's "becomes a Bear" never sticks and
/// Sigrid's protection from God creatures keeps refusing the block.
#[test]
fn sigrid_refuses_a_changeling_token_blocker_until_it_becomes_a_bear() {
    let db = shared_card_db().expect("the committed integration card fixture is required");

    // Unchanged: the token is a God, so Sigrid's protection refuses the block
    // (CR 702.16f). The ordinary Grizzly Bears is the live-prompt control.
    let (mut runner, token) = hire_mercenary(db);
    engine::game::layers::evaluate_layers(runner.state_mut());
    assert_changeling_god(&runner, token);
    next_turn(&mut runner, P1);
    let sigrid = object_named(&runner, "Sigrid, God-Favored");
    let offer = attack_and_block_options(&mut runner, sigrid, P0);
    assert!(
        !offer
            .get(&token)
            .is_some_and(|attackers| attackers.contains(&sigrid)),
        "CR 702.16f: the God token cannot block Sigrid, offer {offer:?}"
    );
    let bears = object_named(&runner, "Grizzly Bears");
    assert!(
        offer
            .get(&bears)
            .is_some_and(|attackers| attackers.contains(&sigrid)),
        "control: an ordinary blocker is offered, offer {offer:?}"
    );
    runner
        .declare_blockers(&[(token, sigrid)])
        .expect_err("a God token may not block Sigrid");
    runner
        .declare_blockers(&[(bears, sigrid)])
        .expect("an ordinary blocker is accepted");

    // Transformed: the printed Unnatural Selection makes the token a Bear, and
    // the exact type line proves the CDA no longer re-expands after the change.
    let (mut runner, token) = hire_mercenary(db);
    next_turn(&mut runner, P1);
    let sigrid = object_named(&runner, "Sigrid, God-Favored");
    pass_priority_to(&mut runner, P0);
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
    engine::game::layers::evaluate_layers(runner.state_mut());
    {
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
        assert_eq!(object.power, Some(3), "the Bear keeps the printed P/T");
        assert_eq!(object.toughness, Some(2), "the Bear keeps the printed P/T");
    }

    // CR 702.7b: Sigrid deals its 2 first-strike damage in a substep before the
    // token's. A 3/2 Bear would die there and deal nothing, so give it +3/+3 (a
    // 6/5): it survives that substep and its own damage lands in the regular
    // one. The pump is the reach guard that the final witness really measures
    // an opposing source's unprevented damage, not Sigrid's first strike.
    let growth = card_in_hand(&runner, "Giant Growth");
    runner.state_mut().players[P0.0 as usize]
        .mana_pool
        .add(ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]));
    pass_priority_to(&mut runner, P0);
    runner.cast(growth).target_object(token).resolve();
    engine::game::layers::evaluate_layers(runner.state_mut());
    {
        let object = &runner.state().objects[&token];
        assert_eq!(
            object.power,
            Some(6),
            "reach guard: Giant Growth is applied"
        );
        assert_eq!(
            object.toughness,
            Some(5),
            "reach guard: the Bear survives Sigrid's 2 first-strike damage"
        );
    }

    let offer = attack_and_block_options(&mut runner, sigrid, P0);
    assert!(
        offer
            .get(&token)
            .is_some_and(|attackers| attackers.contains(&sigrid)),
        "CR 205.1a + CR 613.3: the Bear may block Sigrid, offer {offer:?}"
    );
    runner
        .declare_blockers(&[(token, sigrid)])
        .expect("the Bear may block Sigrid");
    runner.combat_damage();
    runner.advance_until_stack_empty();
    // CR 702.16e + CR 704.5g: the Bear is no longer a God, so its 6 combat
    // damage is not prevented and is lethal to the 2/2 Sigrid.
    assert_eq!(
        runner.state().objects[&sigrid].zone,
        Zone::Graveyard,
        "the 6/5 Bear's combat damage is not prevented, so Sigrid dies"
    );
    assert_eq!(
        runner.state().objects[&token].zone,
        Zone::Battlefield,
        "control: the pumped Bear survives Sigrid's 2 first-strike damage and dealt its own"
    );
    assert_eq!(
        runner.state().objects[&token].damage_marked,
        2,
        "Sigrid's first-strike damage still reaches the token"
    );
}
