//! Runtime tests for the additive-Equipment grant class: a static that makes
//! artifacts Equipment "in addition to their other types" and grants them a
//! quoted "Equipped creature gets +N/+0" static together with bare equip
//! abilities.
//!
//! Cards (verbatim Oracle text):
//!
//! - **Arterial Alchemy** {2}{R}, Enchantment: "When this enchantment enters,
//!   create a Blood token for each opponent you have. (It's an artifact with
//!   "{1}, {T}, Discard a card, Sacrifice this token: Draw a card.")" /
//!   "Blood tokens you control are Equipment in addition to their other types
//!   and have "Equipped creature gets +2/+0" and equip {2}."
//! - **Dan Lewis** {1}{R}, Legendary Creature — Human 2/2: "Noncreature,
//!   non-Equipment artifacts you control are Equipment in addition to their
//!   other types and have "Equipped creature gets +1/+0" and equip {1}." /
//!   "Doctor's companion (You can have two commanders if the other is the
//!   Doctor.)"
//! - **Gemcutter Buccaneer** {3}{R}, Creature — Orc Pirate Artificer 1/3:
//!   "Whenever this creature or another Pirate you control enters, create a
//!   tapped Treasure token." / "Treasures you control are Equipment in addition
//!   to their other types and have "Equipped creature gets +2/+0," equip Pirate
//!   {1}, and equip {3}."
//! - **The Covert Blue Mage** {2}{U}, Legendary Creature — Human Rogue 1/1:
//!   "If The Covert Blue Mage is your commander, your starting deck can contain
//!   any number of cards beyond the maximum deck size. (For example, your deck
//!   can be 120 cards.)" / "When The Covert Blue Mage enters, create a
//!   colorless Equipment artifact token named Covert Sunglasses. It has
//!   "Equipped creature can't be blocked" and equip {2}{W/U}."
//!
//! Before the fix the "and equip {N}" conjunct after a quoted grant was
//! dropped: `strip_quoted_segments` blanked the quote and left "and equip {2}"
//! as the first keyword-list item, which no keyword parser accepts. The Blood
//! tokens became Equipment with no way to equip them.
//!
//! CR 205.1b: the tokens keep their prior types (Artifact, Blood). CR 613.1d +
//! CR 613.1f: the subtype applies in layer 4 and the granted abilities in
//! layer 6 of the same static. CR 702.6a: "Equip [cost]" means "[Cost]: Attach
//! this permanent to target creature you control. Activate only as a sorcery."
//! CR 704.5p: a noncreature permanent that is no longer an Equipment becomes
//! unattached and remains on the battlefield.

use engine::ai_support::legal_actions;
use engine::database::CardDatabase;
use engine::game::casting::activated_ability_definitions;
use engine::game::combat::has_cant_be_blocked_static;
use engine::game::game_object::AttachTarget;
use engine::game::layers::evaluate_layers;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, AbilityTag, Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db as load_db;

const ARTERIAL_ALCHEMY: &str = "When this enchantment enters, create a Blood token for each opponent you have. (It's an artifact with \"{1}, {T}, Discard a card, Sacrifice this token: Draw a card.\")\n\
Blood tokens you control are Equipment in addition to their other types and have \"Equipped creature gets +2/+0\" and equip {2}.";

const DAN_LEWIS: &str = "Noncreature, non-Equipment artifacts you control are Equipment in addition to their other types and have \"Equipped creature gets +1/+0\" and equip {1}.\n\
Doctor's companion (You can have two commanders if the other is the Doctor.)";

const GEMCUTTER_BUCCANEER: &str = "Whenever this creature or another Pirate you control enters, create a tapped Treasure token.\n\
Treasures you control are Equipment in addition to their other types and have \"Equipped creature gets +2/+0,\" equip Pirate {1}, and equip {3}.";

const THE_COVERT_BLUE_MAGE: &str = "If The Covert Blue Mage is your commander, your starting deck can contain any number of cards beyond the maximum deck size. (For example, your deck can be 120 cards.)\n\
When The Covert Blue Mage enters, create a colorless Equipment artifact token named Covert Sunglasses. It has \"Equipped creature can't be blocked\" and equip {2}{W/U}.";

/// CR 111.10g: a Blood token's ability, for the opponent's Blood board object.
const BLOOD_TOKEN: &str = "{1}, {T}, Discard a card, Sacrifice this token: Draw a card.";

fn add_mana(runner: &mut GameRunner, player: PlayerId, mana: &[ManaType]) {
    for &color in mana {
        runner.state_mut().players[player.0 as usize]
            .mana_pool
            .add(ManaUnit::new(color, ObjectId(0), false, vec![]));
    }
}

fn mana_left(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].mana_pool.total()
}

fn has_subtype(runner: &GameRunner, id: ObjectId, subtype: &str) -> bool {
    runner.state().objects[&id]
        .card_types
        .subtypes
        .iter()
        .any(|s| s == subtype)
}

fn power_toughness(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

/// The tokens with `subtype` that `player` controls on the battlefield.
fn tokens_with_subtype(runner: &GameRunner, player: PlayerId, subtype: &str) -> Vec<ObjectId> {
    runner
        .state()
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let obj = &runner.state().objects[id];
            obj.controller == player && obj.is_token && has_subtype(runner, *id, subtype)
        })
        .collect()
}

/// The runtime indices of `source`'s equip abilities (CR 702.6a: an
/// Equip-tagged ability that attaches its source).
fn equip_indices(runner: &GameRunner, source: ObjectId) -> Vec<usize> {
    activated_ability_definitions(runner.state(), source)
        .into_iter()
        .filter(|(_, ability)| {
            ability.ability_tag == Some(AbilityTag::Equip)
                && matches!(*ability.effect, Effect::Attach { .. })
        })
        .map(|(index, _)| index)
        .collect()
}

/// The runtime indices of `source`'s activated abilities that draw a card.
fn draw_indices(runner: &GameRunner, source: ObjectId) -> Vec<usize> {
    activated_ability_definitions(runner.state(), source)
        .into_iter()
        .filter(|(_, ability)| matches!(*ability.effect, Effect::Draw { .. }))
        .map(|(index, _)| index)
        .collect()
}

/// The generic mana cost of `source`'s ability at `index`.
fn generic_cost(runner: &GameRunner, source: ObjectId, index: usize) -> u32 {
    let (_, ability) = activated_ability_definitions(runner.state(), source)
        .into_iter()
        .find(|(i, _)| *i == index)
        .expect("ability index");
    match ability.cost {
        Some(AbilityCost::Mana {
            cost:
                ManaCost::Cost {
                    generic,
                    ref shards,
                },
        }) if shards.is_empty() => generic,
        other => panic!("equip must cost generic mana, got {other:?}"),
    }
}

fn offers_activation(runner: &GameRunner, source: ObjectId, index: usize) -> bool {
    legal_actions(runner.state()).iter().any(|action| {
        matches!(
            action,
            GameAction::ActivateAbility { source_id, ability_index, .. }
                if *source_id == source && *ability_index == index
        )
    })
}

/// Drive the real turn structure (CR 500.1) from P0's current turn to P0's
/// next upkeep (CR 503.1), declaring no attackers in each combat (CR 508.1).
fn advance_to_own_next_upkeep(runner: &mut GameRunner) {
    let start_turn = runner.state().turn_number;
    for _ in 0..16 {
        let state = runner.state();
        if state.phase == Phase::Upkeep
            && state.active_player == P0
            && state.turn_number > start_turn
        {
            return;
        }
        if matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. }) {
            runner.declare_attackers(&[]).expect("declare no attackers");
            continue;
        }
        let next = if state.phase == Phase::Upkeep {
            Phase::Draw
        } else {
            Phase::Upkeep
        };
        runner.advance_to_phase(next);
    }
    panic!(
        "P0's next upkeep was not reached: {:?} turn {} active {:?} waiting {:?}",
        runner.state().phase,
        runner.state().turn_number,
        runner.state().active_player,
        runner.state().waiting_for
    );
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the game must be back at a priority window: {:?}",
        runner.state().waiting_for
    );
}

/// Activate `source`'s equip ability at `index` through
/// `GameAction::ActivateAbility`, check the announced target set contains
/// `host` and none of `illegal` (CR 702.6a / CR 702.6c), choose `host`, pay
/// from the pool, and resolve.
fn equip_checking_targets(
    runner: &mut GameRunner,
    source: ObjectId,
    index: usize,
    host: ObjectId,
    illegal: &[ObjectId],
) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("equip must be activatable");
    match &runner.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. } => {
            let legal = &target_slots[0].legal_targets;
            assert!(
                legal.contains(&TargetRef::Object(host)),
                "{host:?} must be a legal equip target: {legal:?}"
            );
            for id in illegal {
                assert!(
                    !legal.contains(&TargetRef::Object(*id)),
                    "{id:?} must not be a legal equip target: {legal:?}"
                );
            }
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(host)),
                })
                .expect("choose the equip target");
        }
        // The engine skips the prompt when exactly one object is a legal
        // target, so every object in `illegal` was excluded from the set; the
        // attachment check below proves that one object was `host`.
        WaitingFor::ManaPayment { .. } | WaitingFor::Priority { .. } => {
            assert!(
                !runner.state().stack.is_empty(),
                "the equip ability must be on the stack"
            );
        }
        other => panic!("expected equip target selection, got {other:?}"),
    }
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner
            .act(GameAction::PassPriority)
            .expect("finalize the equip payment from the pool");
    }
    runner.advance_until_stack_empty();
    assert_settled(runner);
    assert_eq!(
        runner.state().objects[&source].attached_to,
        Some(AttachTarget::Object(host)),
        "CR 702.6a: equip attaches the source to the target creature"
    );
}

/// P0 casts Arterial Alchemy from hand in main phase 1 and resolves it and its
/// enters trigger. `setup` adds further objects before the game starts.
/// Returns the runner, Alchemy, P0's Grizzly Bears, and `setup`'s value.
fn alchemy_board<T>(
    setup: impl FnOnce(&mut GameScenario, &CardDatabase) -> T,
) -> Option<(GameRunner, ObjectId, ObjectId, T)> {
    let db = load_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let alchemy = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Arterial Alchemy", ARTERIAL_ALCHEMY)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 2,
        })
        .id();
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let extra = setup(&mut scenario, db);
    let mut runner = scenario.build();
    add_mana(
        &mut runner,
        P0,
        &[ManaType::Red, ManaType::Colorless, ManaType::Colorless],
    );
    runner.cast(alchemy).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&alchemy].zone, Zone::Battlefield);
    Some((runner, alchemy, bear, extra))
}

/// The one Blood token P0 controls after Alchemy's trigger (one opponent).
fn only_blood(runner: &GameRunner) -> ObjectId {
    let bloods = tokens_with_subtype(runner, P0, "Blood");
    assert_eq!(
        bloods.len(),
        1,
        "Arterial Alchemy creates a Blood token for each opponent (one)"
    );
    bloods[0]
}

/// Acceptance 1: the Blood token becomes an Equipment, keeps Artifact and
/// Blood, and has the granted equip {2} (CR 205.1b, CR 613.1d, CR 702.6a).
#[test]
fn arterial_alchemy_blood_becomes_equipment_with_equip() {
    let Some((runner, _alchemy, _bear, ())) = alchemy_board(|_, _| ()) else {
        return;
    };
    let blood = only_blood(&runner);

    assert!(has_subtype(&runner, blood, "Equipment"));
    assert!(has_subtype(&runner, blood, "Blood"));
    assert!(
        runner.state().objects[&blood]
            .card_types
            .core_types
            .contains(&CoreType::Artifact),
        "CR 205.1b: the Blood keeps its Artifact type"
    );
    // The equip conjunct after the quoted grant is granted once.
    let equips = equip_indices(&runner, blood);
    assert_eq!(equips.len(), 1, "the Blood has exactly one equip ability");
    assert_eq!(generic_cost(&runner, blood, equips[0]), 2);
}

/// Acceptance 2: equip {2} is offered only at sorcery speed (CR 702.6a + CR
/// 602.5d: during your main phase while the stack is empty), targets only a
/// creature you control, and gives +2/+0. Both windows that fail the sorcery
/// timing are reached through public actions: P0's next upkeep, and P0's main
/// phase with Disenchant on the stack.
#[test]
fn arterial_alchemy_equip_is_sorcery_speed_and_pumps() {
    let Some((mut runner, _alchemy, bear, (opponent_bear, disenchant, opponent_ring))) =
        alchemy_board(|scenario, db| {
            // A card in hand lets the Blood's own ability be paid, so the
            // instant-speed paired positives below are reachable.
            scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
            // Library cards for the draw steps on the way to P0's next upkeep.
            for player in [P0, P1] {
                for _ in 0..2 {
                    scenario.add_real_card(player, "Grizzly Bears", Zone::Library, db);
                }
            }
            let disenchant = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db);
            let opponent_ring = scenario.add_real_card(P1, "Sol Ring", Zone::Battlefield, db);
            let opponent_bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
            (opponent_bear, disenchant, opponent_ring)
        })
    else {
        return;
    };
    let blood = only_blood(&runner);
    let equip = *equip_indices(&runner, blood)
        .first()
        .expect("the Blood has a granted equip ability");
    let draw = *draw_indices(&runner, blood)
        .first()
        .expect("the Blood keeps its draw ability");

    // Negative window 1: P0's next upkeep, reached through the turn structure.
    // CR 602.5d: equip is activated only as a sorcery.
    advance_to_own_next_upkeep(&mut runner);
    assert_settled(&runner);
    add_mana(&mut runner, P0, &[ManaType::Colorless, ManaType::Colorless]);
    assert!(
        !offers_activation(&runner, blood, equip),
        "equip must not be offered during upkeep"
    );
    // Paired positive: the Blood's own ability is offered in the same window.
    assert!(
        offers_activation(&runner, blood, draw),
        "the Blood's draw ability must be offered during upkeep"
    );
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: blood,
                ability_index: equip,
                payment_mode: CastPaymentMode::Auto,
            })
            .is_err(),
        "activating equip during upkeep must be rejected"
    );

    // Negative window 2: P0's main phase with Disenchant on the stack. CR
    // 602.5d + CR 307.1: a sorcery-speed ability needs an empty stack too.
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    add_mana(&mut runner, P0, &[ManaType::White, ManaType::Colorless]);
    runner
        .cast(disenchant)
        .target_object(opponent_ring)
        .commit();
    assert_eq!(runner.state().objects[&disenchant].zone, Zone::Stack);
    add_mana(&mut runner, P0, &[ManaType::Colorless, ManaType::Colorless]);
    assert!(
        !offers_activation(&runner, blood, equip),
        "equip must not be offered while a spell is on the stack"
    );
    // Paired positive: the Blood's own ability is offered in the same window.
    assert!(
        offers_activation(&runner, blood, draw),
        "the Blood's draw ability must be offered while a spell is on the stack"
    );
    assert!(
        runner
            .act(GameAction::ActivateAbility {
                source_id: blood,
                ability_index: equip,
                payment_mode: CastPaymentMode::Auto,
            })
            .is_err(),
        "activating equip while a spell is on the stack must be rejected"
    );
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&opponent_ring].zone, Zone::Graveyard);

    // Main phase with an empty stack: equip is offered, and only P0's
    // creature is a legal target ("target creature you control").
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(offers_activation(&runner, blood, equip));
    equip_checking_targets(&mut runner, blood, equip, bear, &[opponent_bear]);

    assert_eq!(mana_left(&runner, P0), 0, "equip {{2}} was paid");
    // CR 301.5a + CR 613.4c: the equipped creature gets +2/+0.
    assert_eq!(power_toughness(&runner, bear), (Some(4), Some(2)));
}

/// Acceptance 3: the Blood keeps its own "{1}, {T}, Discard a card, Sacrifice
/// this token: Draw a card." and it still works.
#[test]
fn arterial_alchemy_blood_keeps_its_draw_ability() {
    let Some((mut runner, _alchemy, _bear, hand_card)) = alchemy_board(|scenario, db| {
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
        scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db)
    }) else {
        return;
    };
    let blood = only_blood(&runner);
    // The Blood holds both the granted equip and its own draw ability.
    assert_eq!(equip_indices(&runner, blood).len(), 1);
    let draws = draw_indices(&runner, blood);
    assert_eq!(draws.len(), 1, "the Blood keeps its draw ability");

    let library_before = runner.state().players[P0.0 as usize].library.len();
    add_mana(&mut runner, P0, &[ManaType::Colorless]);
    runner
        .activate(blood, draws[0])
        .pay_with(&[hand_card])
        .resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);

    let player = &runner.state().players[P0.0 as usize];
    assert_eq!(player.library.len(), library_before - 1, "drew one card");
    assert_eq!(player.hand.len(), 1, "discarded one card and drew one");
    assert_eq!(runner.state().objects[&hand_card].zone, Zone::Graveyard);
    assert!(
        !runner.state().battlefield.contains(&blood),
        "the Blood was sacrificed"
    );
}

/// Acceptance 4: a Blood token created after Alchemy entered is also an
/// Equipment with equip {2} (CR 611.3a: the static applies to whatever its
/// text indicates at any given moment).
#[test]
fn arterial_alchemy_affects_blood_created_later() {
    let Some((mut runner, _alchemy, _bear, epicure)) = alchemy_board(|scenario, db| {
        scenario.add_real_card(P0, "Voldaren Epicure", Zone::Hand, db)
    }) else {
        return;
    };
    add_mana(&mut runner, P0, &[ManaType::Red]);
    runner.cast(epicure).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);

    let bloods = tokens_with_subtype(&runner, P0, "Blood");
    assert_eq!(bloods.len(), 2, "Alchemy's Blood and the Epicure's Blood");
    for blood in bloods {
        assert!(has_subtype(&runner, blood, "Equipment"));
        assert_eq!(equip_indices(&runner, blood).len(), 1);
    }
}

/// Acceptance 5: when Alchemy leaves, the Blood stops being an Equipment and
/// becomes unattached (CR 704.5p; ruling: "Blood tokens stop being Equipment
/// if Arterial Alchemy leaves the battlefield. If any of them are attached to
/// creatures at that time, they become unattached.").
#[test]
fn arterial_alchemy_leaving_unattaches_blood() {
    let Some((mut runner, alchemy, bear, disenchant)) =
        alchemy_board(|scenario, db| scenario.add_real_card(P0, "Disenchant", Zone::Hand, db))
    else {
        return;
    };
    let blood = only_blood(&runner);
    let equip = equip_indices(&runner, blood)[0];
    add_mana(&mut runner, P0, &[ManaType::Colorless, ManaType::Colorless]);
    equip_checking_targets(&mut runner, blood, equip, bear, &[]);
    // Reach guard: equipped and pumped before Alchemy leaves.
    assert_eq!(power_toughness(&runner, bear), (Some(4), Some(2)));

    add_mana(&mut runner, P0, &[ManaType::White, ManaType::Colorless]);
    runner.cast(disenchant).target_object(alchemy).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);

    assert_eq!(runner.state().objects[&alchemy].zone, Zone::Graveyard);
    // CR 704.5p: the Blood stays on the battlefield, unattached.
    assert!(runner.state().battlefield.contains(&blood));
    assert!(!has_subtype(&runner, blood, "Equipment"));
    assert_eq!(runner.state().objects[&blood].attached_to, None);
    assert!(equip_indices(&runner, blood).is_empty());
    assert_eq!(power_toughness(&runner, bear), (Some(2), Some(2)));
}

/// Acceptance 6: an opponent's Blood token is unaffected ("Blood tokens you
/// control"; CR 109.5), while P0's own Blood is affected in the same game.
#[test]
fn arterial_alchemy_ignores_opponents_blood() {
    let Some((mut runner, _alchemy, _bear, opponent_blood)) = alchemy_board(|scenario, _| {
        scenario
            .add_artifact_from_oracle(P1, "Blood", BLOOD_TOKEN)
            .with_subtypes(vec!["Blood"])
            .id()
    }) else {
        return;
    };
    // CR 111.10g: the opponent's Blood is a token.
    runner
        .state_mut()
        .objects
        .get_mut(&opponent_blood)
        .unwrap()
        .is_token = true;
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());

    let own_blood = only_blood(&runner);
    assert!(has_subtype(&runner, own_blood, "Equipment"));
    assert_eq!(equip_indices(&runner, own_blood).len(), 1);

    assert_eq!(
        tokens_with_subtype(&runner, P1, "Blood"),
        vec![opponent_blood]
    );
    assert!(!has_subtype(&runner, opponent_blood, "Equipment"));
    assert!(equip_indices(&runner, opponent_blood).is_empty());
}

/// Dan Lewis: a noncreature, non-Equipment artifact becomes an Equipment with
/// equip {1}, and the equipped creature gets +1/+0 (CR 613.6: the affected set
/// fixed in layer 4 is kept for the layer-6 grants).
#[test]
fn dan_lewis_artifact_gains_equip_one() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Dan Lewis", 2, 2, DAN_LEWIS)
        .as_legendary()
        .with_subtypes(vec!["Human"]);
    let ring = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    let thopter = scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    runner.state_mut().layers_dirty.mark_full();
    evaluate_layers(runner.state_mut());

    // Reach guard: Sol Ring is an Equipment and keeps its mana ability.
    assert!(has_subtype(&runner, ring, "Equipment"));
    assert!(!runner.state().objects[&ring].abilities.is_empty());
    let equips = equip_indices(&runner, ring);
    assert_eq!(equips.len(), 1, "Sol Ring has exactly one equip ability");
    assert_eq!(generic_cost(&runner, ring, equips[0]), 1);
    // Hostile: an artifact creature is not affected.
    assert!(!has_subtype(&runner, thopter, "Equipment"));
    assert!(equip_indices(&runner, thopter).is_empty());

    add_mana(&mut runner, P0, &[ManaType::Colorless]);
    equip_checking_targets(&mut runner, ring, equips[0], bear, &[]);
    assert_eq!(power_toughness(&runner, bear), (Some(3), Some(2)));
}

/// Gemcutter Buccaneer: a Treasure has exactly two equips, equip Pirate {1}
/// and equip {3} (CR 702.6c + CR 702.6d). The Pirate one can target only a
/// Pirate; the {3} one can target any creature P0 controls.
#[test]
fn gemcutter_buccaneer_treasure_has_two_equips() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let gemcutter = scenario
        .add_creature_to_hand_from_oracle(P0, "Gemcutter Buccaneer", 1, 3, GEMCUTTER_BUCCANEER)
        .with_subtypes(vec!["Orc", "Pirate", "Artificer"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 3,
        })
        .id();
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    add_mana(
        &mut runner,
        P0,
        &[
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    runner.cast(gemcutter).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    // Reach guard: Gemcutter is a Pirate on the battlefield.
    assert!(has_subtype(&runner, gemcutter, "Pirate"));

    let treasures = tokens_with_subtype(&runner, P0, "Treasure");
    assert_eq!(
        treasures.len(),
        1,
        "Gemcutter's enters trigger made a Treasure"
    );
    let treasure = treasures[0];
    assert!(has_subtype(&runner, treasure, "Equipment"));
    let mut equips: Vec<(u32, usize)> = equip_indices(&runner, treasure)
        .into_iter()
        .map(|index| (generic_cost(&runner, treasure, index), index))
        .collect();
    equips.sort();
    assert_eq!(
        equips.iter().map(|(cost, _)| *cost).collect::<Vec<_>>(),
        vec![1, 3],
        "the Treasure has equip Pirate {{1}} and equip {{3}}, once each"
    );
    let (pirate_equip, generic_equip) = (equips[0].1, equips[1].1);

    // Equip Pirate {1}: Gemcutter (a Pirate) is legal, the Bears are not.
    add_mana(&mut runner, P0, &[ManaType::Colorless]);
    equip_checking_targets(&mut runner, treasure, pirate_equip, gemcutter, &[bear]);
    assert_eq!(power_toughness(&runner, gemcutter), (Some(3), Some(3)));

    // Equip {3}: the Bears are legal.
    add_mana(
        &mut runner,
        P0,
        &[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    equip_checking_targets(&mut runner, treasure, generic_equip, bear, &[]);
    assert_eq!(power_toughness(&runner, bear), (Some(4), Some(2)));
    assert_eq!(power_toughness(&runner, gemcutter), (Some(1), Some(3)));
}

/// The Covert Blue Mage: its enters trigger creates Covert Sunglasses, whose
/// token definition carries the "It has ... and equip {2}{W/U}" grant. The
/// token's equip costs {2}{W/U} (CR 702.6a), it targets only a creature P0
/// controls, and the equipped creature can't be blocked (CR
/// 509.1b) while the opponent's creature still can.
#[test]
fn covert_blue_mage_sunglasses_token_has_equip() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let mage = scenario
        .add_creature_to_hand_from_oracle(P0, "The Covert Blue Mage", 1, 1, THE_COVERT_BLUE_MAGE)
        .as_legendary()
        .with_subtypes(vec!["Human", "Rogue"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 2,
        })
        .id();
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let opponent_bear = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    add_mana(
        &mut runner,
        P0,
        &[ManaType::Blue, ManaType::Colorless, ManaType::Colorless],
    );
    runner.cast(mage).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&mage].zone, Zone::Battlefield);

    let sunglasses: Vec<ObjectId> = tokens_with_subtype(&runner, P0, "Equipment")
        .into_iter()
        .filter(|id| runner.state().objects[id].name == "Covert Sunglasses")
        .collect();
    assert_eq!(
        sunglasses.len(),
        1,
        "the enters trigger created Covert Sunglasses"
    );
    let sunglasses = sunglasses[0];
    // CR 702.6a: the granted equip reaches the token with its {2}{W/U} cost.
    let equips = equip_indices(&runner, sunglasses);
    assert!(!equips.is_empty(), "Covert Sunglasses has an equip ability");
    for (index, ability) in activated_ability_definitions(runner.state(), sunglasses) {
        if equips.contains(&index) {
            assert_eq!(
                ability.cost,
                Some(AbilityCost::Mana {
                    cost: ManaCost::Cost {
                        shards: vec![ManaCostShard::WhiteBlue],
                        generic: 2,
                    },
                }),
                "equip costs {{2}}{{W/U}}"
            );
        }
    }
    // Before the equip, neither Bears is unblockable.
    assert!(!has_cant_be_blocked_static(runner.state(), bear));
    assert!(!has_cant_be_blocked_static(runner.state(), opponent_bear));

    add_mana(
        &mut runner,
        P0,
        &[ManaType::White, ManaType::Colorless, ManaType::Colorless],
    );
    assert!(offers_activation(&runner, sunglasses, equips[0]));
    equip_checking_targets(&mut runner, sunglasses, equips[0], bear, &[opponent_bear]);
    assert_eq!(mana_left(&runner, P0), 0, "equip {{2}}{{W/U}} was paid");

    // CR 509.1b: the equipped creature can't be blocked; the opponent's
    // creature is unaffected.
    assert!(has_cant_be_blocked_static(runner.state(), bear));
    assert!(!has_cant_be_blocked_static(runner.state(), opponent_bear));
}
