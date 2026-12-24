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
//! - **Armed with Proof** {2}{W}, Enchantment: "When this enchantment enters,
//!   investigate twice. (To investigate, create a Clue token. It's an artifact
//!   with "{2}, Sacrifice this token: Draw a card.")" / "Clues you control are
//!   Equipment in addition to their other types and have "Equipped creature
//!   gets +2/+0" and equip {2}."
//! - **Nahiri, the Lithomancer** {3}{W}{W}, Legendary Planeswalker — Nahiri:
//!   "[−10]: Create a colorless Equipment artifact token named Stoneforged
//!   Blade. It has indestructible, "Equipped creature gets +5/+5 and has double
//!   strike," and equip {0}." (its other abilities are quoted in the const).
//! - **U.S.Agent, John Walker** {3}{W/B}, Legendary Creature — Human Soldier
//!   Hero 3/2: "When U.S.Agent enters, create a colorless Equipment artifact
//!   token named Sturdy Shield with "Equipped creature gets +1/+2" and equip
//!   {2}. Attach it to U.S.Agent."
//! - **Puresteel Paladin** {W}{W}: "Whenever an Equipment you control enters,
//!   you may draw a card." / "Metalcraft — Equipment you control have equip {0}
//!   as long as you control three or more artifacts."
//! - **Cogwork Assembler** {3}: "{7}: Create a token that's a copy of target
//!   artifact. That token gains haste. Exile it at the beginning of the next end
//!   step."
//! - **Voldaren Epicure** {R}: "When this creature enters, it deals 1 damage to
//!   each opponent. Create a Blood token. (It's an artifact with "{1}, {T},
//!   Discard a card, Sacrifice this token: Draw a card.")"
//! - **Sol Ring** {1}: "{T}: Add {C}{C}."
//! - **Ensoul Artifact** {1}{U}, Aura: "Enchant artifact" / "Enchanted artifact
//!   is a creature with base power and toughness 5/5 in addition to its other
//!   types."
//! - **Marvin, Murderous Mimic** {2}, Legendary Artifact Creature — Toy 2/2:
//!   "Marvin has all activated abilities of creatures you control that don't
//!   have the same name as this creature."
//! - **Parcelbeast** {2}{G}{U}: "Mutate {G}{U}" / "{1}, {T}: Look at the top card
//!   of your library. If it's a land card, you may put it onto the battlefield.
//!   If you don't put the card onto the battlefield, put it into your hand."
//! - **Mirrorform** {4}{U}{U}, Instant: "Each nonland permanent you control
//!   becomes a copy of target non-Aura permanent."
//! - **Lizard Blades** {1}{R}, Artifact Creature — Equipment Lizard 1/1: "Double
//!   strike" / "Equipped creature has double strike." / "Reconfigure {2}"
//!
//! Before the fix the "and equip {N}" conjunct after a quoted grant was
//! dropped: `strip_quoted_segments` blanked the quote and left "and equip {2}"
//! as the first keyword-list item, which no keyword parser accepts. The Blood
//! tokens became Equipment with no equip ability of their own.
//!
//! CR 205.1b: the tokens keep their prior types (Artifact, Blood). CR 613.1d +
//! CR 613.1f: the subtype applies in layer 4 and the granted abilities in
//! layer 6 of the same static. CR 702.6a: "Equip [cost]" means "[Cost]: Attach
//! this permanent to target creature you control. Activate only as a sorcery."
//! CR 704.5p: a noncreature permanent that is no longer an Equipment becomes
//! unattached and remains on the battlefield.
//!
//! The Covert Blue Mage's token gets its equip from the token's own text, not
//! from an additive grant. So do Nahiri's Stoneforged Blade and U.S.Agent's
//! Sturdy Shield. CR 111.3: the creating effect's text defines the token's
//! characteristics, so that equip is one of the token's own abilities, and CR
//! 113.2c makes it one instance: each of these tokens has exactly one equip. A
//! copy of the token has it once too (CR 707.2). An identical equip granted by
//! another source (Puresteel Paladin) is a second instance (CR 113.2c + CR
//! 702.6d).

use engine::ai_support::legal_actions;
use engine::database::CardDatabase;
use engine::game::casting::activated_ability_definitions;
use engine::game::combat::has_cant_be_blocked_static;
use engine::game::game_object::{AttachTarget, DisplaySource};
use engine::game::mana_sources::activatable_mana_source_selections;
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use engine::game::replay::{ReplayError, ReplayPlayer};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityCost, AbilityTag, CharacteristicSetRef, Effect, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, GameState, ManaChoiceContext, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::replay::{
    ReplayHeader, ReplayLog, EQUIP_NUMBERING_FORMAT_VERSION, REPLAY_FORMAT_VERSION,
};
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

const ARMED_WITH_PROOF: &str = "When this enchantment enters, investigate twice. (To investigate, create a Clue token. It's an artifact with \"{2}, Sacrifice this token: Draw a card.\")\n\
Clues you control are Equipment in addition to their other types and have \"Equipped creature gets +2/+0\" and equip {2}.";

const NAHIRI_THE_LITHOMANCER: &str = "[+2]: Create a 1/1 white Kor Soldier creature token. You may attach an Equipment you control to it.\n\
[−2]: You may put an Equipment card from your hand or graveyard onto the battlefield.\n\
[−10]: Create a colorless Equipment artifact token named Stoneforged Blade. It has indestructible, \"Equipped creature gets +5/+5 and has double strike,\" and equip {0}.\n\
Nahiri, the Lithomancer can be your commander.";

const MYSTIC_REFLECTION: &str = "Choose target nonlegendary creature. The next time one or more creatures or planeswalkers enter this turn, they enter as copies of the chosen creature.\n\
Foretell {U} (During your turn, you may pay {2} and exile this card from your hand face down. Cast it on a later turn for its foretell cost.)";

const US_AGENT_JOHN_WALKER: &str = "When U.S.Agent enters, create a colorless Equipment artifact token named Sturdy Shield with \"Equipped creature gets +1/+2\" and equip {2}. Attach it to U.S.Agent.";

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

/// How many equip activations of `source` `legal_actions` offers: the
/// `ActivateAbility` entries for `source` at an Equip-tagged index.
fn count_offered_equips(runner: &GameRunner, source: ObjectId) -> usize {
    let equips = equip_indices(runner, source);
    legal_actions(runner.state())
        .iter()
        .filter(|action| {
            matches!(
                action,
                GameAction::ActivateAbility { source_id, ability_index, .. }
                    if *source_id == source && equips.contains(ability_index)
            )
        })
        .count()
}

/// The tokens named `name` that P0 controls on the battlefield.
fn p0_tokens_named(runner: &GameRunner, name: &str) -> Vec<ObjectId> {
    tokens_with_subtype(runner, P0, "Equipment")
        .into_iter()
        .filter(|id| runner.state().objects[id].name == name)
        .collect()
}

/// Asserts that `source`'s ability at `index` costs {2}{W/U}.
fn assert_costs_two_white_blue(runner: &GameRunner, source: ObjectId, index: usize) {
    let (_, ability) = activated_ability_definitions(runner.state(), source)
        .into_iter()
        .find(|(i, _)| *i == index)
        .expect("ability index");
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

/// Pass priority until the stack is empty, declining each "you may" choice
/// (CR 608.2d) on the way. Returns how many were declined.
fn resolve_declining_optional(runner: &mut GameRunner) -> usize {
    let mut declined = 0;
    for _ in 0..8 {
        runner.advance_until_stack_empty();
        if !matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { .. }
        ) {
            break;
        }
        runner
            .act(GameAction::DecideOptionalEffect { accept: false })
            .expect("decline the optional effect");
        declined += 1;
    }
    assert_settled(runner);
    declined
}

/// P0 activates Nahiri's [−10] through `GameAction::ActivateAbility`, found by
/// its loyalty cost rather than an index, and resolves it (declining any
/// "you may" on the way). Returns the Stoneforged Blade and the number of
/// optional effects declined.
fn nahiri_ultimate(runner: &mut GameRunner, nahiri: ObjectId) -> (ObjectId, usize) {
    let (index, _) = activated_ability_definitions(runner.state(), nahiri)
        .into_iter()
        .find(|(_, ability)| ability.cost == Some(AbilityCost::Loyalty { amount: -10 }))
        .expect("Nahiri has a [−10] loyalty ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: nahiri,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Nahiri's [−10]");
    let declined = resolve_declining_optional(runner);
    // CR 704.5i: Nahiri left at loyalty 0 is put into the graveyard.
    assert_eq!(runner.state().objects[&nahiri].zone, Zone::Graveyard);
    let blades = p0_tokens_named(runner, "Stoneforged Blade");
    assert_eq!(blades.len(), 1, "the [−10] created Stoneforged Blade");
    (blades[0], declined)
}

/// Drive the real turn structure (CR 500.1) from P0's turn to P1's precombat
/// main phase, declaring no attackers in P0's combat (CR 508.1).
fn advance_to_opponents_precombat_main(runner: &mut GameRunner) {
    for _ in 0..16 {
        let state = runner.state();
        if state.phase == Phase::PreCombatMain && state.active_player == P1 {
            return;
        }
        if matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. }) {
            runner.declare_attackers(&[]).expect("declare no attackers");
            continue;
        }
        let next = if state.active_player == P1 {
            Phase::PreCombatMain
        } else {
            Phase::Upkeep
        };
        runner.advance_to_phase(next);
    }
    panic!(
        "P1's precombat main was not reached: {:?} turn {} active {:?} waiting {:?}",
        runner.state().phase,
        runner.state().turn_number,
        runner.state().active_player,
        runner.state().waiting_for
    );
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
/// control"; CR 109.5), while P0's own Blood is affected in the same game. The
/// opponent's Blood is made by the opponent's real token creation: P1 casts
/// Voldaren Epicure in P1's own main phase and its enters trigger resolves.
#[test]
fn arterial_alchemy_ignores_opponents_blood() {
    let Some((mut runner, _alchemy, _bear, epicure)) = alchemy_board(|scenario, db| {
        // A library card for P1's draw step on the way to P1's main phase.
        scenario.add_real_card(P1, "Grizzly Bears", Zone::Library, db);
        scenario.add_real_card(P1, "Voldaren Epicure", Zone::Hand, db)
    }) else {
        return;
    };
    let own_blood = only_blood(&runner);

    advance_to_opponents_precombat_main(&mut runner);
    assert_settled(&runner);
    let life_before = runner.state().players[P0.0 as usize].life;
    add_mana(&mut runner, P1, &[ManaType::Red]);
    runner.cast(epicure).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    // Reach guard: the Epicure's enters trigger resolved.
    assert_eq!(runner.state().objects[&epicure].zone, Zone::Battlefield);
    assert_eq!(
        runner.state().players[P0.0 as usize].life,
        life_before - 1,
        "the Epicure dealt 1 damage to P0"
    );

    let opponent_bloods = tokens_with_subtype(&runner, P1, "Blood");
    assert_eq!(opponent_bloods.len(), 1, "the Epicure created one Blood");
    let opponent_blood = opponent_bloods[0];
    assert!(runner.state().objects[&opponent_blood].is_token);
    // Reach guard: the opponent's Blood has its own draw ability.
    assert_eq!(draw_indices(&runner, opponent_blood).len(), 1);
    assert!(!has_subtype(&runner, opponent_blood, "Equipment"));
    assert!(equip_indices(&runner, opponent_blood).is_empty());

    // Paired positive: P0's Blood is still affected in the same game.
    assert_eq!(only_blood(&runner), own_blood);
    assert!(has_subtype(&runner, own_blood, "Equipment"));
    assert_eq!(equip_indices(&runner, own_blood).len(), 1);
}

/// Dan Lewis: a noncreature, non-Equipment artifact becomes an Equipment with
/// equip {1}, and the equipped creature gets +1/+0 (CR 613.6: the affected set
/// fixed in layer 4 is kept for the layer-6 grants). CR 613.1f: Dan's effect
/// only adds abilities, so Sol Ring can still use "{T}: Add {C}{C}." to pay its
/// own equip {1}.
#[test]
fn dan_lewis_artifact_gains_equip_one() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dan = scenario
        .add_creature_to_hand_from_oracle(P0, "Dan Lewis", 2, 2, DAN_LEWIS)
        .as_legendary()
        .with_subtypes(vec!["Human"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .id();
    let ring = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    let thopter = scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, &[ManaType::Red, ManaType::Colorless]);
    runner.cast(dan).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&dan].zone, Zone::Battlefield);
    assert_eq!(
        mana_left(&runner, P0),
        0,
        "Dan Lewis was paid from the pool"
    );
    assert!(
        !runner.state().objects[&ring].tapped,
        "Sol Ring was not tapped to cast Dan Lewis"
    );

    // Reach guard: Sol Ring is an Equipment with exactly one equip {1}.
    assert!(has_subtype(&runner, ring, "Equipment"));
    let equips = equip_indices(&runner, ring);
    assert_eq!(equips.len(), 1, "Sol Ring has exactly one equip ability");
    assert_eq!(generic_cost(&runner, ring, equips[0]), 1);
    // Hostile: an artifact creature is not affected.
    assert!(!has_subtype(&runner, thopter, "Equipment"));
    assert!(equip_indices(&runner, thopter).is_empty());

    // Activate Sol Ring's printed mana ability after the layer-6 equip grant.
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == ring)
        .expect("Sol Ring's mana ability is offered");
    runner
        .act(GameAction::ActivateManaSource { selection })
        .expect("activate Sol Ring's mana ability");
    assert!(runner.state().objects[&ring].tapped, "Sol Ring was tapped");
    let pool = &runner.state().players[P0.0 as usize].mana_pool;
    assert_eq!(pool.total(), 2, "Sol Ring added two mana");
    assert_eq!(
        pool.count_color(ManaType::Colorless),
        2,
        "Sol Ring added {{C}}{{C}}"
    );

    // Its equip {1} is paid from that mana.
    equip_checking_targets(&mut runner, ring, equips[0], bear, &[]);
    assert_eq!(
        mana_left(&runner, P0),
        1,
        "equip {{1}} spent one of the {{C}}{{C}}"
    );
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

/// P0 casts The Covert Blue Mage from hand in main phase 1 and resolves it and
/// its enters trigger. `setup` adds further objects before the game starts.
/// Returns the runner, P0's Grizzly Bears, P1's Grizzly Bears, Covert
/// Sunglasses, and `setup`'s value.
fn covert_board<T>(
    setup: impl FnOnce(&mut GameScenario, &CardDatabase) -> T,
) -> Option<(GameRunner, ObjectId, ObjectId, ObjectId, T)> {
    let db = load_db()?;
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
    let extra = setup(&mut scenario, db);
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

    let sunglasses = p0_tokens_named(&runner, "Covert Sunglasses");
    assert_eq!(
        sunglasses.len(),
        1,
        "the enters trigger created Covert Sunglasses"
    );
    Some((runner, bear, opponent_bear, sunglasses[0], extra))
}

/// The Covert Blue Mage: its enters trigger creates Covert Sunglasses, whose
/// creating text gives it "Equipped creature can't be blocked" and equip
/// {2}{W/U}. CR 111.3 + CR 113.2c: that equip is one of the token's own
/// abilities and one instance, so the token has exactly one equip, and it is
/// the only equip activation offered. It costs {2}{W/U} (CR 702.6a), targets
/// only a creature P0 controls, and the equipped creature can't be blocked
/// (CR 509.1b) while the opponent's creature still can.
#[test]
fn covert_blue_mage_sunglasses_token_has_equip() {
    let Some((mut runner, bear, opponent_bear, sunglasses, ())) = covert_board(|_, _| ()) else {
        return;
    };
    let equips = equip_indices(&runner, sunglasses);
    assert_eq!(equips.len(), 1, "Covert Sunglasses has exactly one equip");
    assert_costs_two_white_blue(&runner, sunglasses, equips[0]);
    // Before the equip, neither Bears is unblockable.
    assert!(!has_cant_be_blocked_static(runner.state(), bear));
    assert!(!has_cant_be_blocked_static(runner.state(), opponent_bear));

    add_mana(
        &mut runner,
        P0,
        &[ManaType::White, ManaType::Colorless, ManaType::Colorless],
    );
    assert_eq!(
        count_offered_equips(&runner, sunglasses),
        1,
        "exactly one equip activation is offered"
    );
    assert!(offers_activation(&runner, sunglasses, equips[0]));
    equip_checking_targets(&mut runner, sunglasses, equips[0], bear, &[opponent_bear]);
    assert_eq!(mana_left(&runner, P0), 0, "equip {{2}}{{W/U}} was paid");

    // CR 509.1b: the equipped creature can't be blocked; the opponent's
    // creature is unaffected. The token's quoted static still applies.
    assert!(has_cant_be_blocked_static(runner.state(), bear));
    assert!(!has_cant_be_blocked_static(runner.state(), opponent_bear));
}

/// CR 707.2 + CR 111.3: a copy of Covert Sunglasses (Cogwork Assembler) copies
/// the token's characteristics as its creating effect defined them, so the copy
/// has its equip once too. Ruling (Cogwork Assembler, 2017-02-09): "If the
/// copied artifact is a token, the token created with Cogwork Assembler copies
/// the original characteristics of that token as stated by the effect that
/// that created that token."
#[test]
fn cogwork_copy_of_covert_sunglasses_has_one_equip() {
    let Some((mut runner, _bear, _opponent_bear, sunglasses, cogwork)) =
        covert_board(|scenario, db| {
            scenario.add_real_card(P0, "Cogwork Assembler", Zone::Battlefield, db)
        })
    else {
        return;
    };
    add_mana(&mut runner, P0, &[ManaType::Colorless; 7]);
    runner
        .activate(cogwork, 0)
        .target_object(sunglasses)
        .resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(mana_left(&runner, P0), 0, "{{7}} was paid");

    let copies: Vec<ObjectId> = p0_tokens_named(&runner, "Covert Sunglasses")
        .into_iter()
        .filter(|id| *id != sunglasses)
        .collect();
    assert_eq!(copies.len(), 1, "Cogwork Assembler made one copy");
    let copy = copies[0];
    // Reach guard: the copy is the Cogwork token (haste) and an Equipment.
    assert!(runner.state().objects[&copy].has_keyword(&Keyword::Haste));
    assert!(has_subtype(&runner, copy, "Equipment"));

    let equips = equip_indices(&runner, copy);
    assert_eq!(equips.len(), 1, "the copy has exactly one equip");
    assert_costs_two_white_blue(&runner, copy, equips[0]);
    assert_eq!(
        equip_indices(&runner, sunglasses).len(),
        1,
        "the original still has exactly one equip"
    );
}

/// Nahiri, the Lithomancer's [−10]: Stoneforged Blade's creating text gives it
/// equip {0}. CR 111.3 + CR 113.2c: the Blade has exactly one equip, and it
/// works with no mana.
#[test]
fn nahiri_stoneforged_blade_has_one_equip_zero() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nahiri = scenario
        .add_planeswalker_from_oracle(
            P0,
            "Nahiri, the Lithomancer",
            "Nahiri",
            10,
            NAHIRI_THE_LITHOMANCER,
        )
        .as_legendary()
        .id();
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let (blade, declined) = nahiri_ultimate(&mut runner, nahiri);
    assert_eq!(declined, 0, "no optional effect was offered");

    assert!(runner.state().objects[&blade].has_keyword(&Keyword::Indestructible));
    let equips = equip_indices(&runner, blade);
    assert_eq!(equips.len(), 1, "Stoneforged Blade has exactly one equip");
    assert_eq!(generic_cost(&runner, blade, equips[0]), 0);
    assert_eq!(count_offered_equips(&runner, blade), 1);

    equip_checking_targets(&mut runner, blade, equips[0], bear, &[]);
    assert_eq!(power_toughness(&runner, bear), (Some(7), Some(7)));
}

/// Hostile row: Puresteel Paladin's metalcraft grants Stoneforged Blade a
/// second equip {0}. CR 113.2c + CR 702.6d: an identical equip granted by
/// another source is a second instance, and either may be activated. Ruling
/// (Puresteel Paladin, 2020-08-07): "You may still activate the Equipment's
/// other equip abilities if you wish."
#[test]
fn stoneforged_blade_with_puresteel_keeps_two_equips() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let nahiri = scenario
        .add_planeswalker_from_oracle(
            P0,
            "Nahiri, the Lithomancer",
            "Nahiri",
            10,
            NAHIRI_THE_LITHOMANCER,
        )
        .as_legendary()
        .id();
    scenario.add_real_card(P0, "Puresteel Paladin", Zone::Battlefield, db);
    // With the Blade, three artifacts for metalcraft.
    scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    let (blade, declined) = nahiri_ultimate(&mut runner, nahiri);
    // Reach guard: Puresteel's "you may draw a card" triggered on the Blade.
    assert_eq!(declined, 1, "Puresteel Paladin's draw was declined");

    let equips = equip_indices(&runner, blade);
    assert_eq!(
        equips.len(),
        2,
        "the Blade's own equip and Puresteel's granted equip"
    );
    for &index in &equips {
        assert_eq!(generic_cost(&runner, blade, index), 0);
        assert!(offers_activation(&runner, blade, index));
    }
    assert_eq!(count_offered_equips(&runner, blade), 2);

    equip_checking_targets(&mut runner, blade, equips[1], bear, &[]);
    assert_eq!(power_toughness(&runner, bear), (Some(7), Some(7)));
}

/// U.S.Agent, John Walker: Sturdy Shield's equip sits in its own equip-only
/// static, the shape of most equip tokens. CR 111.3 + CR 113.2c + CR 702.6a:
/// the Shield has exactly one equip, and its "Equipped creature gets +1/+2"
/// still applies.
#[test]
fn us_agent_sturdy_shield_has_one_equip() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let agent = scenario
        .add_creature_to_hand_from_oracle(P0, "U.S.Agent, John Walker", 3, 2, US_AGENT_JOHN_WALKER)
        .as_legendary()
        .with_subtypes(vec!["Human", "Soldier", "Hero"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::WhiteBlack],
            generic: 3,
        })
        .id();
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    add_mana(
        &mut runner,
        P0,
        &[
            ManaType::White,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    runner.cast(agent).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&agent].zone, Zone::Battlefield);

    let shields = p0_tokens_named(&runner, "Sturdy Shield");
    assert_eq!(shields.len(), 1, "the enters trigger created Sturdy Shield");
    let shield = shields[0];
    // Reach guard: the trigger attached the Shield to U.S.Agent.
    assert_eq!(
        runner.state().objects[&shield].attached_to,
        Some(AttachTarget::Object(agent))
    );
    assert_eq!(power_toughness(&runner, agent), (Some(4), Some(4)));

    let equips = equip_indices(&runner, shield);
    assert_eq!(equips.len(), 1, "Sturdy Shield has exactly one equip");
    assert_eq!(generic_cost(&runner, shield, equips[0]), 2);
    add_mana(&mut runner, P0, &[ManaType::Colorless, ManaType::Colorless]);
    assert_eq!(count_offered_equips(&runner, shield), 1);

    equip_checking_targets(&mut runner, shield, equips[0], bear, &[]);
    assert_eq!(mana_left(&runner, P0), 0, "equip {{2}} was paid");
    assert_eq!(power_toughness(&runner, bear), (Some(3), Some(4)));
    assert_eq!(power_toughness(&runner, agent), (Some(3), Some(2)));
}

/// Armed with Proof: CR 701.16a, "Investigate" means "Create a Clue token."
/// Investigating twice makes two Clues. Each is an Equipment with exactly one
/// equip {2} and keeps its own draw ability (CR 111.10f), and the equipped
/// creature gets +2/+0.
#[test]
fn armed_with_proof_investigates_two_clues_with_one_equip_each() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let armed = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Armed with Proof", ARMED_WITH_PROOF)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 2,
        })
        .id();
    let bear = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    add_mana(
        &mut runner,
        P0,
        &[ManaType::White, ManaType::Colorless, ManaType::Colorless],
    );
    runner.cast(armed).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&armed].zone, Zone::Battlefield);

    let clues = tokens_with_subtype(&runner, P0, "Clue");
    assert_eq!(clues.len(), 2, "investigate twice made two Clues");
    for &clue in &clues {
        assert!(has_subtype(&runner, clue, "Equipment"));
        assert!(runner.state().objects[&clue]
            .card_types
            .core_types
            .contains(&CoreType::Artifact));
        let equips = equip_indices(&runner, clue);
        assert_eq!(equips.len(), 1, "each Clue has exactly one equip");
        assert_eq!(generic_cost(&runner, clue, equips[0]), 2);
        assert_eq!(
            draw_indices(&runner, clue).len(),
            1,
            "each Clue keeps its draw ability"
        );
    }

    let (equipped, other) = (clues[0], clues[1]);
    let equip = equip_indices(&runner, equipped)[0];
    add_mana(&mut runner, P0, &[ManaType::Colorless, ManaType::Colorless]);
    equip_checking_targets(&mut runner, equipped, equip, bear, &[]);
    assert_eq!(mana_left(&runner, P0), 0, "equip {{2}} was paid");
    assert_eq!(power_toughness(&runner, bear), (Some(4), Some(2)));
    assert_eq!(runner.state().objects[&other].attached_to, None);
}

// ---------------------------------------------------------------------------
// Replay format 16: an older recording is refused where this change renumbers
// an object's abilities (`ReplayPlayer`'s equip-numbering check). The released
// v0.148.0 recordings are in `token_equip_replay_released_writer.rs`; these rows
// cover the shapes no released recording carries.
// ---------------------------------------------------------------------------

/// The last replay format whose equips may be numbered differently.
const OLD: u32 = EQUIP_NUMBERING_FORMAT_VERSION - 1;
/// The current replay format.
const NEW: u32 = REPLAY_FORMAT_VERSION;

/// A recording stamped with replay format `format` holding `actions`.
fn log_at(format: u32, actions: Vec<(PlayerId, GameAction)>) -> ReplayLog {
    let mut log = ReplayLog::new(ReplayHeader {
        accepted_registrations: None,
        format_config: FormatConfig::standard(),
        match_config: Default::default(),
        player_count: 2,
        first_player: Some(0),
        seed: 42,
        deck_data: None,
    });
    log.format_version = Some(format);
    for (actor, action) in actions {
        log.push_action(actor, action);
    }
    log
}

/// Replays P0's `action`, recorded at replay format `format`, from the
/// runner's current state through `ReplayPlayer::seek`.
fn replay_one(
    runner: &GameRunner,
    format: u32,
    action: GameAction,
) -> Result<GameState, ReplayError> {
    let mut player = ReplayPlayer::from_test_checkpoint(
        log_at(format, vec![(P0, action)]),
        runner.state().clone(),
    );
    player.seek(1).cloned()
}

fn activation(source: ObjectId, index: usize) -> GameAction {
    GameAction::ActivateAbility {
        source_id: source,
        ability_index: index,
        payment_mode: CastPaymentMode::Auto,
    }
}

/// The replay stopped at its one action with the format-16 compatibility
/// error.
fn assert_equip_numbering_refusal(result: Result<GameState, ReplayError>) {
    match result {
        Err(ReplayError::Desync { index: 0, message })
            if message.contains(&format!(
                "replay format version {EQUIP_NUMBERING_FORMAT_VERSION}"
            )) && message.contains("which older formats may have numbered differently") => {}
        Err(other) => panic!("expected the equip-numbering refusal, got {other:?}"),
        Ok(_) => panic!("the old-format action replayed"),
    }
}

/// The replay applied its one action.
fn assert_replays(result: Result<GameState, ReplayError>) -> GameState {
    result.unwrap_or_else(|error| panic!("the recording replays: {error:?}"))
}

/// The activation is pending (a target prompt) or on the stack.
fn assert_activation_pending(state: &GameState, source: ObjectId) {
    assert!(
        matches!(state.waiting_for, WaitingFor::TargetSelection { .. })
            || state.stack.iter().any(|entry| entry.source_id == source),
        "the activation was accepted: {:?}",
        state.waiting_for
    );
}

/// P0 casts U.S.Agent, John Walker from hand in main phase 1 and resolves it
/// and its enters trigger, which creates Sturdy Shield attached to it. `setup`
/// adds further objects before the game starts. Returns the runner, U.S.Agent,
/// Sturdy Shield, and `setup`'s value.
fn us_agent_board<T>(
    setup: impl FnOnce(&mut GameScenario, &CardDatabase) -> T,
) -> Option<(GameRunner, ObjectId, ObjectId, T)> {
    let db = load_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let agent = scenario
        .add_creature_to_hand_from_oracle(P0, "U.S.Agent, John Walker", 3, 2, US_AGENT_JOHN_WALKER)
        .as_legendary()
        .with_subtypes(vec!["Human", "Soldier", "Hero"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::WhiteBlack],
            generic: 3,
        })
        .id();
    let extra = setup(&mut scenario, db);
    let mut runner = scenario.build();
    add_mana(
        &mut runner,
        P0,
        &[
            ManaType::White,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    runner.cast(agent).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    let shields = p0_tokens_named(&runner, "Sturdy Shield");
    assert_eq!(shields.len(), 1, "the enters trigger created Sturdy Shield");
    Some((runner, agent, shields[0], extra))
}

/// P0 casts `paladin` (Puresteel Paladin, {W}{W}) and resolves it. Cast last,
/// so its "Whenever an Equipment you control enters" never triggers.
fn cast_puresteel_paladin(runner: &mut GameRunner, paladin: ObjectId) {
    add_mana(runner, P0, &[ManaType::White, ManaType::White]);
    runner.cast(paladin).resolve();
    runner.advance_until_stack_empty();
    assert_settled(runner);
    assert_eq!(runner.state().objects[&paladin].zone, Zone::Battlefield);
}

/// Whether `source`'s ability at `index` costs {0}.
fn costs_nothing(runner: &GameRunner, source: ObjectId, index: usize) -> bool {
    activated_ability_definitions(runner.state(), source)
        .iter()
        .any(|(i, ability)| {
            *i == index
                && matches!(
                    &ability.cost,
                    Some(AbilityCost::Mana {
                        cost: ManaCost::Cost { shards, generic: 0 },
                    }) if shards.is_empty()
                )
        })
}

/// `source`'s granted Puresteel Paladin equip {0}: its one equip costing
/// nothing, next to its own equip.
fn puresteel_equip(runner: &GameRunner, source: ObjectId) -> usize {
    let equips = equip_indices(runner, source);
    assert_eq!(
        equips.len(),
        2,
        "its own equip and Puresteel Paladin's granted equip"
    );
    let free: Vec<usize> = equips
        .into_iter()
        .filter(|index| costs_nothing(runner, source, *index))
        .collect();
    assert_eq!(free.len(), 1, "one equip {{0}}");
    free[0]
}

/// R-C1 (CR 707.2 + CR 113.2c): a Cogwork Assembler token copy of Sturdy Shield
/// copies the token's equip, so older formats gave the copy the same second,
/// granted equip as the original. Under Puresteel Paladin an old recording is
/// refused at the copy's Puresteel equip; the same recording at the current
/// format plays.
#[test]
fn old_replay_refuses_a_cogwork_copy_of_sturdy_shield_at_its_granted_equip() {
    let Some((mut runner, _agent, shield, (cogwork, paladin))) = us_agent_board(|scenario, db| {
        let cogwork = scenario.add_real_card(P0, "Cogwork Assembler", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
        let paladin = scenario.add_real_card(P0, "Puresteel Paladin", Zone::Hand, db);
        (cogwork, paladin)
    }) else {
        return;
    };
    add_mana(&mut runner, P0, &[ManaType::Colorless; 7]);
    runner.activate(cogwork, 0).target_object(shield).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    let copies: Vec<ObjectId> = p0_tokens_named(&runner, "Sturdy Shield")
        .into_iter()
        .filter(|id| *id != shield)
        .collect();
    assert_eq!(copies.len(), 1, "Cogwork Assembler made one copy");
    let copy = copies[0];
    cast_puresteel_paladin(&mut runner, paladin);
    let slot = puresteel_equip(&runner, copy);
    println!(
        "R-C1 copy characteristic set: {:?}",
        runner.state().objects[&copy].characteristic_set()
    );

    assert_equip_numbering_refusal(replay_one(&runner, OLD, activation(copy, slot)));
    // A recording from the equip format itself plays too, whatever came after it.
    for format in [EQUIP_NUMBERING_FORMAT_VERSION, NEW] {
        let state = assert_replays(replay_one(&runner, format, activation(copy, slot)));
        assert_activation_pending(&state, copy);
    }
}

/// R-C2 (CR 707.2): Sculpting Steel ("You may have this artifact enter as a
/// copy of any artifact on the battlefield.") entering as a copy of Sturdy
/// Shield holds the Shield's equip through its layer-1 copy values. Under
/// Puresteel Paladin an old recording is refused at its Puresteel equip; the
/// same recording at the current format plays.
#[test]
fn old_replay_refuses_a_sculpting_steel_copy_of_sturdy_shield_at_its_granted_equip() {
    let Some((mut runner, _agent, shield, (steel, paladin))) = us_agent_board(|scenario, db| {
        let steel = scenario.add_real_card(P0, "Sculpting Steel", Zone::Hand, db);
        scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
        let paladin = scenario.add_real_card(P0, "Puresteel Paladin", Zone::Hand, db);
        (steel, paladin)
    }) else {
        return;
    };
    add_mana(&mut runner, P0, &[ManaType::Colorless; 3]);
    runner.cast(steel).replacement_choice(0).resolve();
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::CopyTargetChoice { source_id, valid_targets, .. }
                if *source_id == steel && valid_targets.contains(&shield)
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(shield)),
        })
        .expect("Sculpting Steel copies Sturdy Shield");
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    // Reach guard (probe P2): the copy's abilities come from a layer-1 copy
    // effect.
    assert_eq!(runner.state().objects[&steel].name, "Sturdy Shield");
    assert!(
        matches!(
            runner.state().objects[&steel].characteristic_set(),
            CharacteristicSetRef::Copied(_)
        ),
        "{:?}",
        runner.state().objects[&steel].characteristic_set()
    );
    cast_puresteel_paladin(&mut runner, paladin);
    let slot = puresteel_equip(&runner, steel);

    assert_equip_numbering_refusal(replay_one(&runner, OLD, activation(steel, slot)));
    let state = assert_replays(replay_one(&runner, NEW, activation(steel, slot)));
    assert_activation_pending(&state, steel);
}

/// R-C5 (CR 608.2h + CR 707.2): Mystic Reflection chooses Covert Sunglasses,
/// animated by Ensoul Artifact, and Disenchant then destroys them, so the token
/// is gone when Ornithopter enters as a copy of its last-known copiable values.
/// The token has no token art, so the copy is not marked as a token's; it has no
/// printed identity either. Under Puresteel Paladin an old recording is refused
/// at its Puresteel equip; the same recording at the current format plays.
#[test]
fn old_replay_refuses_a_last_known_copy_of_a_departed_covert_sunglasses() {
    let Some((
        mut runner,
        _bear,
        _opponent_bear,
        sunglasses,
        (ensoul, mystic, disenchant, entrant, paladin),
    )) = covert_board(|scenario, db| {
        let ensoul = scenario.add_real_card(P0, "Ensoul Artifact", Zone::Hand, db);
        let mystic = scenario
            .add_spell_to_hand_from_oracle(P0, "Mystic Reflection", true, MYSTIC_REFLECTION)
            .id();
        let disenchant = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db);
        let entrant = scenario.add_real_card(P0, "Ornithopter", Zone::Hand, db);
        scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
        scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
        let paladin = scenario.add_real_card(P0, "Puresteel Paladin", Zone::Hand, db);
        (ensoul, mystic, disenchant, entrant, paladin)
    })
    else {
        return;
    };
    add_mana(&mut runner, P0, &[ManaType::Blue, ManaType::Colorless]);
    runner.cast(ensoul).target_object(sunglasses).resolve();
    runner.advance_until_stack_empty();
    runner.cast(mystic).target_object(sunglasses).resolve();
    runner.advance_until_stack_empty();
    add_mana(&mut runner, P0, &[ManaType::White, ManaType::Colorless]);
    runner.cast(disenchant).target_object(sunglasses).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert!(
        p0_tokens_named(&runner, "Covert Sunglasses").is_empty(),
        "reach: Disenchant destroyed the token"
    );
    runner.cast(entrant).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    // Reach guards: a nontoken whose abilities come from a layer-1 copy effect.
    let copy = &runner.state().objects[&entrant];
    assert_eq!(copy.zone, Zone::Battlefield);
    assert_eq!(copy.name, "Covert Sunglasses");
    assert!(!copy.is_token);
    assert!(
        matches!(copy.characteristic_set(), CharacteristicSetRef::Copied(_)),
        "{:?}",
        copy.characteristic_set()
    );
    // Neither the token marker nor a printed identity says what it copied.
    assert_eq!(copy.display_source, DisplaySource::Card);
    assert_eq!(copy.printed_ref, None);
    cast_puresteel_paladin(&mut runner, paladin);
    let slot = puresteel_equip(&runner, entrant);

    assert_equip_numbering_refusal(replay_one(&runner, OLD, activation(entrant, slot)));
    let state = assert_replays(replay_one(&runner, NEW, activation(entrant, slot)));
    assert_activation_pending(&state, entrant);
}

/// A board with Bonesplitter (printed "Equip {1}"), Sol Ring, Grizzly Bears and
/// Puresteel Paladin in hand; `setup` adds the copier. Returns the runner,
/// Bonesplitter, Puresteel Paladin and `setup`'s value.
fn bonesplitter_board(
    setup: impl FnOnce(&mut GameScenario, &CardDatabase) -> ObjectId,
) -> Option<(GameRunner, ObjectId, ObjectId, ObjectId)> {
    let db = load_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bonesplitter = scenario.add_real_card(P0, "Bonesplitter", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let paladin = scenario.add_real_card(P0, "Puresteel Paladin", Zone::Hand, db);
    let copier = setup(&mut scenario, db);
    Some((scenario.build(), bonesplitter, paladin, copier))
}

/// `copy` is a copy of Bonesplitter, whose printed equip (CR 702.6a, CR 707.2)
/// kept its numbering. While that equip is its only ability, an old recording
/// plays it. Under Puresteel Paladin the check refuses both equips, wider than
/// needed: a copied set does not tell a printed equip from a token's. At the
/// current format both play.
fn assert_old_replay_plays_a_lone_copied_equip_only(
    runner: &mut GameRunner,
    copy: ObjectId,
    paladin: ObjectId,
) {
    assert_eq!(equip_indices(runner, copy), vec![0]);
    let state = assert_replays(replay_one(runner, OLD, activation(copy, 0)));
    assert_activation_pending(&state, copy);

    cast_puresteel_paladin(runner, paladin);
    assert_eq!(puresteel_equip(runner, copy), 1);
    let equips = equip_indices(runner, copy);
    assert_eq!(
        equips
            .iter()
            .map(|index| generic_cost(runner, copy, *index))
            .collect::<Vec<_>>(),
        vec![1, 0],
        "Bonesplitter's equip {{1}}, then Puresteel Paladin's equip {{0}}"
    );
    for index in equips {
        assert_equip_numbering_refusal(replay_one(runner, OLD, activation(copy, index)));
        let state = assert_replays(replay_one(runner, NEW, activation(copy, index)));
        assert_activation_pending(&state, copy);
    }
}

/// CR 707.2 + CR 702.6a: a Cogwork Assembler token copy of Bonesplitter has the
/// printed equip once, as its own ability. An old recording plays it alone, and
/// is refused once Puresteel Paladin grants a second (over-refusal).
#[test]
fn old_replay_plays_a_cogwork_copy_of_bonesplitter_only_without_a_grant() {
    let Some((mut runner, bonesplitter, paladin, cogwork)) = bonesplitter_board(|scenario, db| {
        scenario.add_real_card(P0, "Cogwork Assembler", Zone::Battlefield, db)
    }) else {
        return;
    };
    add_mana(&mut runner, P0, &[ManaType::Colorless; 7]);
    runner
        .activate(cogwork, 0)
        .target_object(bonesplitter)
        .resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    let copies = p0_tokens_named(&runner, "Bonesplitter");
    assert_eq!(copies.len(), 1, "Cogwork Assembler made one copy");
    let copy = copies[0];
    assert!(runner.state().objects[&copy].has_keyword(&Keyword::Haste));

    assert_old_replay_plays_a_lone_copied_equip_only(&mut runner, copy, paladin);
}

/// CR 707.2 + CR 702.6a: Sculpting Steel entering as a copy of Bonesplitter
/// holds the printed equip through its layer-1 copy values. An old recording
/// plays it alone, and is refused once Puresteel Paladin grants a second
/// (over-refusal).
#[test]
fn old_replay_plays_a_sculpting_steel_copy_of_bonesplitter_only_without_a_grant() {
    let Some((mut runner, bonesplitter, paladin, steel)) = bonesplitter_board(|scenario, db| {
        scenario.add_real_card(P0, "Sculpting Steel", Zone::Hand, db)
    }) else {
        return;
    };
    add_mana(&mut runner, P0, &[ManaType::Colorless; 3]);
    runner.cast(steel).replacement_choice(0).resolve();
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bonesplitter)),
        })
        .expect("Sculpting Steel copies Bonesplitter");
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(runner.state().objects[&steel].name, "Bonesplitter");
    assert!(
        matches!(
            runner.state().objects[&steel].characteristic_set(),
            CharacteristicSetRef::Copied(_)
        ),
        "{:?}",
        runner.state().objects[&steel].characteristic_set()
    );

    assert_old_replay_plays_a_lone_copied_equip_only(&mut runner, steel, paladin);
}

/// R-G1 (CR 613.1f + CR 702.6a): under Armed with Proof a Clue's granted equip
/// {2} follows its own "{2}, Sacrifice this token: Draw a card." Older formats
/// dropped that equip, so an old recording is refused at it, and still plays
/// the draw ability before it. At the current format the equip plays.
#[test]
fn old_replay_refuses_a_clues_granted_equip_and_plays_its_draw() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let armed = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Armed with Proof", ARMED_WITH_PROOF)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 2,
        })
        .id();
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Library, db);
    let mut runner = scenario.build();
    add_mana(
        &mut runner,
        P0,
        &[ManaType::White, ManaType::Colorless, ManaType::Colorless],
    );
    runner.cast(armed).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    let clue = tokens_with_subtype(&runner, P0, "Clue")[0];
    let equip = equip_indices(&runner, clue)[0];
    let draw = draw_indices(&runner, clue)[0];
    assert!(draw < equip, "the Clue's own ability comes first");
    add_mana(&mut runner, P0, &[ManaType::Colorless, ManaType::Colorless]);

    assert_equip_numbering_refusal(replay_one(&runner, OLD, activation(clue, equip)));
    // Paired positive: the same old format replays the index before the shift.
    assert_replays(replay_one(&runner, OLD, activation(clue, draw)));
    let state = assert_replays(replay_one(&runner, NEW, activation(clue, equip)));
    assert_activation_pending(&state, clue);
}

/// R-G2 (CR 613.1f): under Dan Lewis, Sol Ring's printed "{T}: Add {C}{C}." is
/// index 0 and its granted equip {1} follows. An old recording of the mana
/// ability replays (the check reads the mana selection's index and lets it
/// through); one of the granted equip is refused.
#[test]
fn old_replay_refuses_sol_rings_granted_equip_and_plays_its_mana_ability() {
    let Some(db) = load_db() else {
        return;
    };
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let dan = scenario
        .add_creature_to_hand_from_oracle(P0, "Dan Lewis", 2, 2, DAN_LEWIS)
        .as_legendary()
        .with_subtypes(vec!["Human"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        })
        .id();
    let ring = scenario.add_real_card(P0, "Sol Ring", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = scenario.build();
    add_mana(&mut runner, P0, &[ManaType::Red, ManaType::Colorless]);
    runner.cast(dan).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    let equips = equip_indices(&runner, ring);
    assert_eq!(equips.len(), 1, "Sol Ring has Dan Lewis's equip {{1}}");
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == ring)
        .expect("Sol Ring's mana ability is offered");
    // Reach guard: the selection names slot 0, before the granted equip.
    assert_eq!(selection.ability_index, Some(0));
    assert!(equips[0] > 0);

    assert_equip_numbering_refusal(replay_one(&runner, OLD, activation(ring, equips[0])));
    let pool_before = mana_left(&runner, P0);
    let state = assert_replays(replay_one(
        &runner,
        OLD,
        GameAction::ActivateManaSource { selection },
    ));
    assert_eq!(
        state.players[P0.0 as usize].mana_pool.total(),
        pool_before + 2,
        "Sol Ring added {{C}}{{C}}"
    );
}

/// R-G3 (CR 613.1f): under Arterial Alchemy an old recording is refused at a
/// Blood token's granted equip {2}; at the current format it plays.
#[test]
fn old_replay_refuses_a_bloods_granted_equip() {
    let Some((mut runner, _alchemy, _bear, ())) = alchemy_board(|_, _| ()) else {
        return;
    };
    let blood = only_blood(&runner);
    let equip = equip_indices(&runner, blood)[0];
    add_mana(&mut runner, P0, &[ManaType::Colorless, ManaType::Colorless]);

    assert_equip_numbering_refusal(replay_one(&runner, OLD, activation(blood, equip)));
    let state = assert_replays(replay_one(&runner, NEW, activation(blood, equip)));
    assert_activation_pending(&state, blood);
}

/// Sturdy Shield's board with Ensoul Artifact ("Enchant artifact" / "Enchanted
/// artifact is a creature with base power and toughness 5/5 in addition to its
/// other types."), Darksteel Mutation and Cryptolith Rite ("Creatures you
/// control have "{T}: Add one mana of any color."") in P0's hand, and library
/// cards for the turns ahead. Ensoul Artifact is cast on the Shield. Returns
/// the runner, the Shield, Darksteel Mutation and Cryptolith Rite.
fn ensouled_shield_board() -> Option<(GameRunner, ObjectId, ObjectId, ObjectId)> {
    let (mut runner, _agent, shield, (ensoul, mutation, rite)) = us_agent_board(|scenario, db| {
        let ensoul = scenario.add_real_card(P0, "Ensoul Artifact", Zone::Hand, db);
        let mutation = scenario.add_real_card(P0, "Darksteel Mutation", Zone::Hand, db);
        let rite = scenario.add_real_card(P0, "Cryptolith Rite", Zone::Hand, db);
        for player in [P0, P1] {
            for _ in 0..2 {
                scenario.add_real_card(player, "Grizzly Bears", Zone::Library, db);
            }
        }
        (ensoul, mutation, rite)
    })?;
    add_mana(&mut runner, P0, &[ManaType::Blue, ManaType::Colorless]);
    runner.cast(ensoul).target_object(shield).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert!(
        runner.state().objects[&shield]
            .card_types
            .core_types
            .contains(&CoreType::Creature),
        "reach: Ensoul Artifact animated the Shield"
    );
    Some((runner, shield, mutation, rite))
}

/// P0 casts Cryptolith Rite and resolves it.
fn cast_cryptolith_rite(runner: &mut GameRunner, rite: ObjectId) {
    add_mana(runner, P0, &[ManaType::Green, ManaType::Colorless]);
    runner.cast(rite).resolve();
    runner.advance_until_stack_empty();
    assert_settled(runner);
    assert_eq!(runner.state().objects[&rite].zone, Zone::Battlefield);
}

/// CR 302.6: a creature taps for a mana ability only once its controller has
/// controlled it continuously since their most recent turn began, so the
/// animated Shield waits for P0's next precombat main phase.
fn advance_to_own_next_precombat_main(runner: &mut GameRunner) {
    advance_to_own_next_upkeep(runner);
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_settled(runner);
}

/// The engine-authored mana selection for `source`'s granted Cryptolith Rite
/// ability.
fn rite_selection(
    runner: &GameRunner,
    source: ObjectId,
) -> engine::types::mana::ManaSourceSelection {
    let selection = activatable_mana_source_selections(runner.state(), P0)
        .into_iter()
        .find(|selection| selection.source.object_id == source)
        .expect("the animated Shield's Cryptolith Rite ability is offered");
    assert!(
        selection.ability_index.is_some(),
        "the selection names an ability slot"
    );
    selection
}

/// R-M1 (CR 613.1f + CR 613.7a): with Ensoul Artifact and Cryptolith Rite the
/// animated Sturdy Shield's granted mana ability follows its equip. Older
/// formats could sort the Shield's duplicate equip before the Rite's grant, so
/// an old recording of that mana ability is refused before `apply`; at the
/// current format it taps the Shield and asks for the mana's color.
#[test]
fn old_replay_refuses_a_granted_mana_ability_after_sturdy_shields_equip() {
    let Some((mut runner, shield, _mutation, rite)) = ensouled_shield_board() else {
        return;
    };
    cast_cryptolith_rite(&mut runner, rite);
    advance_to_own_next_precombat_main(&mut runner);
    assert_eq!(
        equip_indices(&runner, shield).len(),
        1,
        "the Shield's own equip"
    );
    let selection = rite_selection(&runner, shield);

    assert_equip_numbering_refusal(replay_one(
        &runner,
        OLD,
        GameAction::ActivateManaSource {
            selection: selection.clone(),
        },
    ));
    let state = assert_replays(replay_one(
        &runner,
        NEW,
        GameAction::ActivateManaSource {
            selection: selection.clone(),
        },
    ));
    assert!(state.objects[&shield].tapped, "the Shield was tapped");
    // "{T}: Add one mana of any color." stops at its color choice; the pending
    // ability is the Shield's slot that the selection named.
    assert!(
        matches!(
            &state.waiting_for,
            WaitingFor::ChooseManaColor {
                context: ManaChoiceContext::ManaAbility(pending),
                ..
            } if pending.source_id == shield && pending.ability_index == selection.ability_index
        ),
        "Cryptolith Rite's granted ability is pending its color: {:?}",
        state.waiting_for
    );
}

/// R-M2 (CR 702.140e + CR 707.2): Gemrazer mutates on top of the animated Sturdy
/// Shield. The merged permanent has the Shield's equip next to Gemrazer's
/// characteristics, and so does Cackling Counterpart's token copy of it: neither
/// is an Equipment, and both show Gemrazer's printed identity. Cryptolith Rite's
/// mana ability follows the equip, where older formats could sort the duplicate
/// equip first, so an old recording of it is refused on both; at the current
/// format it plays.
#[test]
fn old_replay_refuses_a_granted_mana_ability_on_a_pile_over_sturdy_shield() {
    let Some((mut runner, _agent, shield, (ensoul, gemrazer, counterpart, rite))) =
        us_agent_board(|scenario, db| {
            let ensoul = scenario.add_real_card(P0, "Ensoul Artifact", Zone::Hand, db);
            let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db);
            let counterpart = scenario.add_real_card(P0, "Cackling Counterpart", Zone::Hand, db);
            let rite = scenario.add_real_card(P0, "Cryptolith Rite", Zone::Hand, db);
            for player in [P0, P1] {
                for _ in 0..2 {
                    scenario.add_real_card(player, "Grizzly Bears", Zone::Library, db);
                }
            }
            (ensoul, gemrazer, counterpart, rite)
        })
    else {
        return;
    };
    add_mana(&mut runner, P0, &[ManaType::Blue, ManaType::Colorless]);
    runner.cast(ensoul).target_object(shield).resolve();
    runner.advance_until_stack_empty();
    add_mana(
        &mut runner,
        P0,
        &[ManaType::Green, ManaType::Green, ManaType::Colorless],
    );
    runner
        .cast(gemrazer)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(shield)
        .resolve();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::MutateMergeChoice { player: P0, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .expect("Gemrazer mutates over Sturdy Shield");
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(
        runner.state().objects[&shield].merged_components,
        vec![gemrazer, shield]
    );
    add_mana(
        &mut runner,
        P0,
        &[ManaType::Blue, ManaType::Blue, ManaType::Colorless],
    );
    runner.cast(counterpart).target_object(shield).resolve();
    runner.advance_until_stack_empty();
    let copies = tokens_with_subtype(&runner, P0, "Beast");
    assert_eq!(copies.len(), 1, "Cackling Counterpart made one copy");
    cast_cryptolith_rite(&mut runner, rite);
    advance_to_own_next_precombat_main(&mut runner);

    for source in [shield, copies[0]] {
        // Reach guards: nothing it shows says that a token is part of it.
        let object = &runner.state().objects[&source];
        assert_eq!(object.name, "Gemrazer");
        assert_eq!(object.display_source, DisplaySource::Card);
        assert!(object.printed_ref.is_some());
        assert!(!has_subtype(&runner, source, "Equipment"));
        let equips = equip_indices(&runner, source);
        assert_eq!(equips.len(), 1, "the Shield's own equip");
        let selection = rite_selection(&runner, source);
        assert!(selection.ability_index > Some(equips[0]));

        let action = GameAction::ActivateManaSource { selection };
        assert_equip_numbering_refusal(replay_one(&runner, OLD, action.clone()));
        let state = assert_replays(replay_one(&runner, NEW, action));
        assert!(state.objects[&source].tapped, "the pile was tapped");
    }
}

/// R-R1 (CR 613.1f): Darksteel Mutation ("… and it loses all other abilities
/// …") removes the animated Shield's own abilities before Cryptolith Rite grants
/// it a mana ability. Whether the old format still granted the duplicate equip
/// after that removal cannot be told, so an old recording is refused at every
/// index of the Shield (fail closed); at the current format it plays.
#[test]
fn old_replay_refuses_every_index_once_sturdy_shields_abilities_are_removed() {
    let Some((mut runner, shield, mutation, rite)) = ensouled_shield_board() else {
        return;
    };
    add_mana(&mut runner, P0, &[ManaType::White, ManaType::Colorless]);
    runner.cast(mutation).target_object(shield).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    cast_cryptolith_rite(&mut runner, rite);
    advance_to_own_next_precombat_main(&mut runner);
    // Reach guard: no equip remains on the Shield, and the Rite's grant does.
    assert!(equip_indices(&runner, shield).is_empty());
    let selection = rite_selection(&runner, shield);

    assert_equip_numbering_refusal(replay_one(
        &runner,
        OLD,
        GameAction::ActivateManaSource {
            selection: selection.clone(),
        },
    ));
    let state = assert_replays(replay_one(
        &runner,
        NEW,
        GameAction::ActivateManaSource { selection },
    ));
    assert!(state.objects[&shield].tapped, "the Shield was tapped");
}

/// Casts Parcelbeast for its mutate cost and merges it under `host` (CR 702.140a
/// + CR 702.140c), which keeps its object id.
fn mutate_parcelbeast_under(runner: &mut GameRunner, host: ObjectId, beast: ObjectId) {
    add_mana(runner, P0, &[ManaType::Green, ManaType::Blue]);
    runner
        .cast(beast)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .casting_variant(CastingVariant::Mutate)
        .target_object(host)
        .resolve();
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Bottom,
        })
        .expect("Parcelbeast mutates under the host");
    runner.advance_until_stack_empty();
    assert_settled(runner);
    assert_eq!(
        runner.state().objects[&host].merged_components,
        vec![host, beast]
    );
}

/// Whether `source`'s activated ability `index` is Parcelbeast's "{1}, {T}: Look
/// at the top card of your library. …".
fn is_parcelbeast_look(runner: &GameRunner, source: ObjectId, index: usize) -> bool {
    activated_ability_definitions(runner.state(), source)
        .into_iter()
        .any(|(slot, ability)| slot == index && matches!(*ability.effect, Effect::Dig { .. }))
}

/// R-G1 (CR 613.1f + CR 702.6a): Marvin, Murderous Mimic has the activated
/// abilities of the creatures P0 controls, in the order of their object ids:
/// Cogwork Assembler's "{7}: …", an animated Covert Sunglasses' equip, and the
/// "{7}: …" of a later token copy of Cogwork Assembler. Older formats gave the
/// Sunglasses no equip, so the list was `[{7}, {7}]`, and its index 1 now names
/// the equip. An old recording is refused from there on; index 0 still plays.
#[test]
fn old_replay_refuses_an_ability_gained_after_covert_sunglasses_equip() {
    let Some((mut runner, _bear, _opponent_bear, sunglasses, (marvin, cogwork, ensoul))) =
        covert_board(|scenario, db| {
            let marvin =
                scenario.add_real_card(P0, "Marvin, Murderous Mimic", Zone::Battlefield, db);
            let cogwork = scenario.add_real_card(P0, "Cogwork Assembler", Zone::Battlefield, db);
            let ensoul = scenario.add_real_card(P0, "Ensoul Artifact", Zone::Hand, db);
            (marvin, cogwork, ensoul)
        })
    else {
        return;
    };
    add_mana(&mut runner, P0, &[ManaType::Colorless; 7]);
    runner.activate(cogwork, 0).target_object(cogwork).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    let copies = tokens_with_subtype(&runner, P0, "Assembly-Worker");
    assert_eq!(copies.len(), 1, "Cogwork Assembler copied itself");
    add_mana(&mut runner, P0, &[ManaType::Blue, ManaType::Colorless]);
    runner.cast(ensoul).target_object(sunglasses).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);

    // Reach guards: who gave Marvin each ability, in order.
    assert_eq!(
        activated_ability_definitions(runner.state(), marvin)
            .iter()
            .map(|(_, ability)| ability.granting_object.map(|from| from.object_id))
            .collect::<Vec<_>>(),
        vec![Some(cogwork), Some(sunglasses), Some(copies[0])]
    );
    assert_eq!(equip_indices(&runner, marvin), vec![1]);

    add_mana(&mut runner, P0, &[ManaType::White]);
    add_mana(&mut runner, P0, &[ManaType::Colorless; 7]);
    let state = assert_replays(replay_one(&runner, OLD, activation(marvin, 0)));
    assert_activation_pending(&state, marvin);
    for index in [1, 2] {
        assert_equip_numbering_refusal(replay_one(&runner, OLD, activation(marvin, index)));
        let state = assert_replays(replay_one(&runner, NEW, activation(marvin, index)));
        assert_activation_pending(&state, marvin);
    }
}

/// R-M3 (CR 707.2 + CR 702.140e): Mirrorform makes Covert Sunglasses a copy of
/// Lizard Blades, a printed Equipment creature, and Parcelbeast mutates under it.
/// The merged permanent shows Lizard Blades' characteristics and printed
/// identity, but a merge unites the components' own abilities, so it lists the
/// token's equip, then Parcelbeast's ability. Older formats listed only the
/// latter, so an old recording of it (index 0) names the equip and is refused.
#[test]
fn old_replay_refuses_an_ability_under_covert_sunglasses_that_copied_an_equipment() {
    let Some((mut runner, _bear, _opponent_bear, sunglasses, (blades, mirrorform, beast))) =
        covert_board(|scenario, db| {
            let blades = scenario.add_real_card(P0, "Lizard Blades", Zone::Battlefield, db);
            let mirrorform = scenario.add_real_card(P0, "Mirrorform", Zone::Hand, db);
            let beast = scenario.add_real_card(P0, "Parcelbeast", Zone::Hand, db);
            for player in [P0, P1] {
                for _ in 0..2 {
                    scenario.add_real_card(player, "Grizzly Bears", Zone::Library, db);
                }
            }
            (blades, mirrorform, beast)
        })
    else {
        return;
    };
    add_mana(&mut runner, P0, &[ManaType::Blue; 6]);
    runner.cast(mirrorform).target_object(blades).resolve();
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    mutate_parcelbeast_under(&mut runner, sunglasses, beast);
    advance_to_own_next_precombat_main(&mut runner);

    // Reach guards: a printed Equipment's looks over the token's own equip.
    let object = &runner.state().objects[&sunglasses];
    assert_eq!(object.name, "Lizard Blades");
    assert_eq!(object.display_source, DisplaySource::Card);
    assert!(object.printed_ref.is_some());
    assert!(has_subtype(&runner, sunglasses, "Equipment"));
    assert_eq!(
        activated_ability_definitions(runner.state(), sunglasses).len(),
        2
    );
    assert_eq!(equip_indices(&runner, sunglasses), vec![0]);
    assert_costs_two_white_blue(&runner, sunglasses, 0);
    assert!(is_parcelbeast_look(&runner, sunglasses, 1));

    add_mana(
        &mut runner,
        P0,
        &[ManaType::White, ManaType::Colorless, ManaType::Colorless],
    );
    for index in [0, 1] {
        assert_equip_numbering_refusal(replay_one(&runner, OLD, activation(sunglasses, index)));
        let state = assert_replays(replay_one(&runner, NEW, activation(sunglasses, index)));
        assert_activation_pending(&state, sunglasses);
    }
}
