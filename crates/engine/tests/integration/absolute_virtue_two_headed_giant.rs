//! CR 102.3 + CR 702.16b + CR 702.16e + CR 702.16k + CR 810.1: "You have
//! protection from each of your opponents" (Absolute Virtue) is team-aware in
//! Two-Headed Giant. A teammate's source is not an opponent's source, so a
//! teammate may target and damage the protected player; an opposing team's
//! spell may not target them and its damage is prevented.
//!
//! 2HG seating (`FormatConfig::two_headed_giant()`, 4 players): P0+P1 are team
//! A, P2+P3 team B (see `game::topology::teammates`). Absolute Virtue is built
//! from its pinned printing's verbatim Oracle text (MTGJSON, printing FIN);
//! Shock and Manabarbs are printed cards from the committed integration
//! fixture, and the tapped Forest is a plain basic land.

use engine::game::combat::AttackTarget;
use engine::game::engine::EngineError;
use engine::game::object_reads::Reader;
use engine::game::players::team_life_total;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    AbilityKind, ControllerRef, Effect, PlayerFilter, TargetFilter, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, StackEntryKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::ProtectionTarget;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::statics::StaticMode;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

/// The pinned printing's Oracle text (MTGJSON; printing FIN).
const ABSOLUTE_VIRTUE: &str = "This spell can't be countered.\nFlying\nYou have protection from each of your opponents. (You can't be dealt damage, enchanted, or targeted by anything controlled by your opponents.)";

fn board() -> GameScenario {
    let mut sc = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 10834);
    sc.at_phase(Phase::PreCombatMain);
    sc
}

/// Absolute Virtue under `player`, with its printed characteristics: legendary
/// Avatar Warrior, {6}{W}{U}, 8/8, Flying, "can't be countered", and the
/// printed protection-from-opponents ability. Built rather than looked up, so
/// the test needs no fixture row; the Oracle text is the pinned printing's.
fn absolute_virtue(sc: &mut GameScenario, player: PlayerId) -> ObjectId {
    sc.add_creature(player, "Absolute Virtue", 8, 8)
        .as_legendary()
        .with_subtypes(vec!["Avatar", "Warrior"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White, ManaCostShard::Blue],
            generic: 6,
        })
        .from_oracle_text_with_keywords(&["Flying"], ABSOLUTE_VIRTUE)
        .id()
}

fn red_mana(sc: &mut GameScenario, player: PlayerId) {
    sc.with_mana_pool(
        player,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])],
    );
}

/// Build and run one layers pass, so the static-presence index reflects the
/// scenario board before any legality/prevention query reads it.
fn build_layered(sc: GameScenario) -> GameRunner {
    let mut runner = sc.build();
    engine::game::layers::evaluate_layers(runner.state_mut());
    runner
}

/// Announce `spell` with no targets yet, opening its target-selection prompt.
fn announce(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the cast is announced and reaches target selection");
}

fn legal_targets(runner: &GameRunner) -> Vec<TargetRef> {
    let WaitingFor::TargetSelection { target_slots, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "expected a target-selection prompt, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(target_slots.len(), 1, "Shock has one target slot");
    assert!(
        !target_slots[0].legal_targets.is_empty(),
        "reach guard: the spell offers at least one legal target"
    );
    target_slots[0].legal_targets.clone()
}

/// Pass priority until `player` holds it.
///
/// CR 805.5b: in Two-Headed Giant a team holds priority together, and the
/// window parks on the team's representative. A single-seat `PassPriority`
/// records only that seat's pass, leaving its team holding priority, so the
/// driver must pass for the whole holding team (`pass_holding_team`) to hand
/// priority to the next team (CR 117.3d).
fn pass_priority_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..8 {
        if runner.state().waiting_for == (WaitingFor::Priority { player }) {
            return;
        }
        runner
            .pass_holding_team()
            .expect("the holding team passes priority");
    }
    panic!(
        "{player:?} never received priority: {}",
        runner.waiting_for_kind()
    );
}

/// Resolve the stack and any resolution prompt to an empty-stack priority
/// window (CR 117.4 + CR 805.5b: the holding team passes together).
fn settle(runner: &mut GameRunner) {
    for _ in 0..64 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("the holding team passes");
            }
            WaitingFor::OrderTriggers { triggers, .. } => {
                runner
                    .act(GameAction::OrderTriggers {
                        order: (0..triggers.len()).collect(),
                    })
                    .expect("order the triggers");
            }
            WaitingFor::ReplacementChoice { .. } => {
                runner
                    .act(GameAction::ChooseReplacement { index: 0 })
                    .expect("choose the replacement");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("decide the optional effect");
            }
            other => panic!("unexpected resolution prompt {other:?}"),
        }
    }
    panic!("the stack did not settle");
}

/// Verbatim Scandalmonger Oracle text (Scryfall, MMQ 158).
const SCANDALMONGER: &str = "{2}: Target player discards a card. Any player may activate this ability but only as a sorcery.";

fn scandalmonger_board(
    player_count: u8,
    activator: PlayerId,
) -> (GameRunner, ObjectId, [ObjectId; 2]) {
    let mut sc = GameScenario::new_n_player(player_count, 11479);
    sc.at_phase(Phase::PreCombatMain);
    absolute_virtue(&mut sc, P0);
    let monger = sc
        .add_creature(P0, "Scandalmonger", 3, 3)
        .with_subtypes(vec!["Boar", "Monger"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black],
            generic: 3,
        })
        .from_oracle_text(SCANDALMONGER)
        .id();
    let cards = [
        sc.add_card_to_hand(activator, "Forest"),
        sc.add_card_to_hand(activator, "Island"),
    ];
    for seat in 0..player_count {
        let player = PlayerId(seat);
        if player != activator {
            sc.add_card_to_hand(player, "Mountain");
        }
    }
    sc.with_mana_pool(
        activator,
        vec![ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]); 2],
    );
    let mut runner = build_layered(sc);
    // Scandalmonger's sorcery restriction requires the activator's own turn,
    // not merely priority during Alice's main phase.
    runner.state_mut().active_player = activator;
    runner.state_mut().priority_player = activator;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: activator };
    let abilities = &runner.state().objects[&monger].abilities;
    assert_eq!(abilities.len(), 1);
    let ability = &abilities[0];
    // CR 602.1b: the printed permission and timing are activation instructions.
    assert_eq!(ability.kind, AbilityKind::Activated);
    assert_eq!(ability.activator_filter, Some(PlayerFilter::All));
    assert!(ability.is_sorcery_speed());
    assert!(matches!(
        ability.effect.as_ref(),
        Effect::Discard {
            target: TargetFilter::Player,
            ..
        }
    ));
    assert!(ability.sub_ability.is_none());
    assert!(ability.else_ability.is_none());
    (runner, monger, cards)
}

fn assert_scandalmonger_options(runner: &GameRunner, activator: PlayerId, expected: &[PlayerId]) {
    let WaitingFor::TargetSelection {
        player,
        pending_cast,
        target_slots,
        selection,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Scandalmonger target selection");
    };
    // CR 601.2c + CR 602.2a + CR 702.16k: declare a mandatory legal target
    // using the activator's authority, before any cost is paid.
    assert_eq!(*player, activator);
    assert_eq!(pending_cast.ability.controller, activator);
    assert_eq!(
        pending_cast.ability.announced_source_incarnation,
        Some(runner.state().objects[&pending_cast.object_id].incarnation)
    );
    assert_eq!(target_slots.len(), 1);
    assert!(!target_slots[0].optional);
    assert_eq!(selection.current_slot, 0);
    assert!(selection.selected_slots.is_empty());
    let expected: Vec<_> = expected.iter().map(|p| TargetRef::Player(*p)).collect();
    for offered in [
        &target_slots[0].legal_targets,
        &selection.current_legal_targets,
    ] {
        assert_eq!(offered.len(), expected.len());
        for target in &expected {
            assert!(offered.contains(target), "missing {target:?}: {offered:?}");
        }
    }
}

fn finish_scandalmonger_discard(
    runner: &mut GameRunner,
    monger: ObjectId,
    activator: PlayerId,
    cards: [ObjectId; 2],
) {
    // CR 601.2c + CR 601.2h + CR 602.2b: target declaration precedes payment.
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player, .. } if player == activator
    ));
    let actor = activator.0 as usize;
    assert_eq!(runner.state().players[actor].mana_pool.total(), 2);
    assert!(runner.state().stack.is_empty());
    let pending = runner
        .state()
        .pending_cast
        .as_ref()
        .expect("pending activation");
    let incarnation = runner.state().objects[&monger].incarnation;
    assert_eq!(pending.object_id, monger);
    assert_eq!(pending.ability.controller, activator);
    assert_eq!(pending.ability.targets, vec![TargetRef::Player(activator)]);
    assert_eq!(
        pending.ability.announced_source_incarnation,
        Some(incarnation)
    );
    assert!(pending.ability.trigger_source.is_none());
    let other_hands: Vec<_> = runner
        .state()
        .players
        .iter()
        .filter(|player| player.id != activator)
        .map(|player| (player.id, player.hand.clone()))
        .collect();
    runner
        .act(GameAction::PassPriority)
        .expect("pay Scandalmonger's {2}");
    assert_eq!(runner.state().players[actor].mana_pool.total(), 0);
    assert_eq!(runner.state().objects[&monger].controller, P0);
    assert_eq!(runner.state().stack.len(), 1);
    let entry = &runner.state().stack[0];
    assert_eq!(entry.controller, activator);
    let StackEntryKind::ActivatedAbility { source_id, ability } = &entry.kind else {
        panic!("Scandalmonger must put an activated ability on the stack");
    };
    assert_eq!(*source_id, monger);
    assert_eq!(ability.controller, activator);
    assert_eq!(ability.targets, vec![TargetRef::Player(activator)]);
    assert_eq!(ability.announced_source_incarnation, Some(incarnation));
    // CR 117.3c + CR 117.4: the activator receives priority, then all players
    // pass to resolve the ability. Do not default-answer the discard prompt.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: activator }
    );
    for _ in 0..runner.state().players.len() {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { .. }
        ));
        runner
            .act(GameAction::PassPriority)
            .expect("pass to resolve the discard");
    }
    let WaitingFor::DiscardChoice {
        player,
        count,
        cards: offered,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("Scandalmonger must request a discard, not fail its target recheck");
    };
    // CR 701.9a + CR 701.9b: the targeted player chooses which hand card goes
    // to their graveyard. Two cards force the actual public choice round-trip.
    assert_eq!(*player, activator);
    assert_eq!(*count, 1);
    assert_eq!(offered.len(), 2);
    assert!(offered.contains(&cards[0]));
    assert!(offered.contains(&cards[1]));
    runner
        .act(GameAction::SelectCards {
            cards: vec![cards[1]],
        })
        .expect("discard Island, retaining Forest");
    assert_eq!(runner.state().objects[&cards[1]].zone, Zone::Graveyard);
    assert!(runner.state().players[actor].graveyard.contains(&cards[1]));
    assert_eq!(runner.state().objects[&cards[0]].zone, Zone::Hand);
    assert_eq!(
        runner.state().players[actor]
            .hand
            .iter()
            .copied()
            .collect::<Vec<_>>(),
        vec![cards[0]]
    );
    for (player, hand) in other_hands {
        assert_eq!(runner.state().players[player.0 as usize].hand, hand);
    }
    assert_eq!(runner.state().players[actor].mana_pool.total(), 0);
    assert_eq!(runner.state().objects[&monger].controller, P0);
    assert!(runner.state().stack.is_empty());
    // CR 117.3b: after resolution the active player receives priority.
    assert_eq!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: activator }
    );
}

/// CR 602.2a + CR 702.16k: Bob's activation of Alice's Scandalmonger cannot
/// target Alice through Absolute Virtue. Bob is the sole legal target.
#[test]
fn scandalmonger_noncontroller_auto_targets_self_and_resolves_discard() {
    let (mut runner, monger, cards) = scandalmonger_board(2, P1);
    runner
        .act(GameAction::ActivateAbility {
            source_id: monger,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("Bob may activate Scandalmonger on his main phase");
    finish_scandalmonger_discard(&mut runner, monger, P1, cards);
}

/// CR 601.2c + CR 602.2a + CR 702.16k: both public target APIs reject Alice
/// before costs and accept Bob; Charlie keeps this on the interactive branch.
#[test]
fn scandalmonger_noncontroller_offers_and_validates_only_unprotected_players() {
    for bulk in [false, true] {
        let (mut runner, monger, cards) = scandalmonger_board(3, P1);
        runner
            .act(GameAction::ActivateAbility {
                source_id: monger,
                ability_index: 0,
                payment_mode: CastPaymentMode::Manual,
            })
            .expect("Bob announces Alice's Scandalmonger");
        assert_scandalmonger_options(&runner, P1, &[P1, P2]);
        let actions = engine::ai_support::legal_actions(runner.state());
        for player in [P1, P2] {
            assert!(actions.contains(&GameAction::ChooseTarget {
                target: Some(TargetRef::Player(player)),
            }));
        }
        assert!(!actions.contains(&GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        }));
        let before = runner.state().waiting_for.clone();
        let hands: Vec<_> = runner
            .state()
            .players
            .iter()
            .map(|p| p.hand.clone())
            .collect();
        let choose = |player| {
            if bulk {
                GameAction::SelectTargets {
                    targets: vec![TargetRef::Player(player)],
                }
            } else {
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(player)),
                }
            }
        };
        let error = runner
            .act(choose(P0))
            .expect_err("Alice is not a legal target");
        assert!(matches!(error, EngineError::InvalidAction(_)));
        if !bulk {
            let error = runner
                .act(GameAction::ChooseTarget { target: None })
                .expect_err("Scandalmonger's target is mandatory");
            assert!(matches!(error, EngineError::InvalidAction(_)));
        }
        assert_eq!(runner.state().waiting_for, before);
        assert!(runner.state().stack.is_empty());
        assert_eq!(runner.state().players[1].mana_pool.total(), 2);
        for (player, hand) in runner.state().players.iter().zip(&hands) {
            assert_eq!(&player.hand, hand);
            assert!(player.graveyard.is_empty());
        }
        runner
            .act(choose(P1))
            .expect("Bob remains a valid self-target");
        finish_scandalmonger_discard(&mut runner, monger, P1, cards);
    }
}

/// CR 602.2a + CR 702.16k: Absolute Virtue does not protect Alice from her
/// own Scandalmonger ability. Preserve both player options and actual discard.
#[test]
fn scandalmonger_controller_can_target_self_through_absolute_virtue() {
    let (mut runner, monger, cards) = scandalmonger_board(2, P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: monger,
            ability_index: 0,
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("Alice activates her own Scandalmonger");
    assert_scandalmonger_options(&runner, P0, &[P0, P1]);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("Alice may target herself");
    finish_scandalmonger_discard(&mut runner, monger, P0, cards);
}

/// Reach guard: the card's printed statics parsed as typed abilities, so a
/// refusal below is production behaviour and not a parse gap.
#[test]
fn absolute_virtue_parses_a_team_aware_player_protection() {
    let mut sc = board();
    let virtue = absolute_virtue(&mut sc, P1);
    // `GameScenario::state` is `pub(crate)`; `build` moves that state verbatim
    // into a `GameRunner`, whose `state()` is the public read accessor.
    let runner = sc.build();
    let object = &runner.state().objects[&virtue];
    assert!(
        object
            .base_static_definitions
            .iter()
            .any(|definition| matches!(
                &definition.mode,
                StaticMode::PlayerProtection(ProtectionTarget::FromPlayer(ControllerRef::Opponent))
            )),
        "Absolute Virtue must parse as PlayerProtection(FromPlayer(Opponent)), got {:?}",
        object.base_static_definitions
    );
    assert!(
        object
            .base_static_definitions
            .iter()
            .any(|definition| matches!(&definition.mode, StaticMode::CantBeCountered)),
        "reach guard: the printed spell static parsed too, so no line fell through to a gap"
    );
}

/// CR 702.16b + CR 102.3: an opposing team's spell may not target the protected
/// player, while the caster's own teammate is still targetable.
#[test]
fn an_opposing_teams_spell_cannot_target_the_protected_player() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut sc = board();
    absolute_virtue(&mut sc, P1);
    let shock = sc.add_real_card(P2, "Shock", Zone::Hand, db);
    red_mana(&mut sc, P2);
    let mut runner = build_layered(sc);

    pass_priority_to(&mut runner, P2);
    announce(&mut runner, shock);
    let offered = legal_targets(&runner);
    assert!(
        !offered.contains(&TargetRef::Player(P1)),
        "CR 702.16b: an opposing team's spell may not target the protected player, offered {offered:?}"
    );
    assert!(
        offered.contains(&TargetRef::Player(P3)),
        "control: the caster's teammate is a legal target, offered {offered:?}"
    );

    let life = team_life_total(runner.state(), P2);
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P3)),
        })
        .expect("a teammate is a legal target");
    settle(&mut runner);
    assert_eq!(
        team_life_total(runner.state(), P2),
        life - 2,
        "control: Shock resolved against the caster's teammate"
    );
}

/// CR 102.3 + CR 702.16b: a teammate is not an opponent, so the protected
/// player's teammate may target them and the damage is dealt.
#[test]
fn a_teammates_spell_can_target_and_damage_the_protected_player() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut sc = board();
    absolute_virtue(&mut sc, P1);
    let shock = sc.add_real_card(P0, "Shock", Zone::Hand, db);
    red_mana(&mut sc, P0);
    let mut runner = build_layered(sc);
    let life = team_life_total(runner.state(), P1);

    announce(&mut runner, shock);
    let offered = legal_targets(&runner);
    assert!(
        offered.contains(&TargetRef::Player(P1)),
        "CR 102.3: a teammate's spell may target the protected player, offered {offered:?}"
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("a teammate's spell may target the protected player");
    settle(&mut runner);
    assert_eq!(
        team_life_total(runner.state(), P1),
        life - 2,
        "the teammate's Shock dealt its 2 damage: a teammate is not an opponent"
    );
}

/// CR 702.16e + CR 102.3: Manabarbs controlled by an opponent damages P0, and
/// P0's protection from that opponent prevents it.
#[test]
fn an_opposing_teams_triggered_damage_is_prevented() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut sc = board();
    absolute_virtue(&mut sc, P0);
    sc.add_real_card(P2, "Manabarbs", Zone::Battlefield, db);
    assert_eq!(
        damage_from_tapping_forest(sc),
        0,
        "CR 702.16e: an opposing team's trigger deals no damage to the protected player"
    );
}

/// CR 702.16e + CR 102.3: the same Manabarbs on P0's TEAMMATE is not an
/// opponent's source, so its damage is dealt — the team-aware discriminator for
/// the damage-prevention authority.
#[test]
fn a_teammates_triggered_damage_is_not_prevented() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut sc = board();
    absolute_virtue(&mut sc, P0);
    sc.add_real_card(P1, "Manabarbs", Zone::Battlefield, db);
    assert_eq!(
        damage_from_tapping_forest(sc),
        1,
        "a teammate is not an opponent, so the damage is dealt"
    );
}

/// P0 taps a Forest for mana, firing Manabarbs' "this enchantment deals 1 damage
/// to that player" trigger at P0; returns the protected team's life loss.
fn damage_from_tapping_forest(mut sc: GameScenario) -> i32 {
    let forest = sc.add_basic_land(P0, ManaColor::Green);
    let mut runner = build_layered(sc);
    let life = team_life_total(runner.state(), P0);
    runner
        .act(GameAction::ActivateAbility {
            source_id: forest,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P0 taps the Forest for mana");
    settle(&mut runner);
    life - team_life_total(runner.state(), P0)
}

/// Verbatim Selfless Squire (Scryfall); its second line is the trigger that
/// counts prevention applications.
const SELFLESS_SQUIRE_TEXT: &str = "Flash\nWhen this creature enters, prevent all damage that would be dealt to you this turn.\nWhenever damage that would be dealt to you is prevented, put that many +1/+1 counters on this creature.";

/// Verbatim Hardened Scales (printed Oracle text from
/// `client/public/card-data.json`): one application of N yields N + 1 counters,
/// so two 1-damage applications yield 4 and one 2-damage application yields 3.
const HARDENED_SCALES_TEXT: &str = "If one or more +1/+1 counters would be put on a creature you control, that many plus one +1/+1 counters are put on it instead.";

/// CR 805.10a: make team B (P2 active, P3 teammate) the active team at its
/// precombat main, so both teammates' creatures can attack in one combat.
fn make_team_b_active(runner: &mut GameRunner) {
    runner.state_mut().active_player = P2;
    runner.state_mut().priority_player = P2;
    runner.state_mut().waiting_for = WaitingFor::Priority { player: P2 };
}

/// Selfless Squire on P0's battlefield with its printed characteristics:
/// Human Soldier, {3}{W}, 1/1, Flash, and its verbatim Oracle text.
fn add_squire(sc: &mut GameScenario) -> ObjectId {
    sc.add_creature(P0, "Selfless Squire", 1, 1)
        .with_subtypes(vec!["Human", "Soldier"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 3,
        })
        .from_oracle_text_with_keywords(&["Flash"], SELFLESS_SQUIRE_TEXT)
        .id()
}

fn prevented_pairs(events: &[GameEvent]) -> Vec<(TargetRef, u32)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented { target, amount, .. } => Some((target.clone(), *amount)),
            _ => None,
        })
        .collect()
}

fn counters_on(runner: &GameRunner, obj: ObjectId) -> u32 {
    runner
        .state()
        .objects
        .get(&obj)
        .and_then(|o| {
            o.counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
        })
        .unwrap_or(0)
}

/// Drive one combat in which the active team's creatures attack the named
/// defending players, with no blockers, collecting every emitted event.
/// CR 805.5b: a shared team passes priority together, so every priority window
/// uses `pass_holding_team`.
#[must_use = "combat must be asserted to have actually run — see doc comment"]
fn run_combat_two_team(
    runner: &mut GameRunner,
    attacks: &[(ObjectId, PlayerId)],
) -> (bool, Vec<GameEvent>) {
    let mut attacked = false;
    let mut reached_end_of_combat = false;
    let mut log = Vec::new();
    for _ in 0..200 {
        if matches!(
            runner.state().phase,
            Phase::EndCombat | Phase::PostCombatMain
        ) {
            reached_end_of_combat = true;
            break;
        }
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareAttackers { .. } if !attacked => {
                attacked = true;
                let declaration: Vec<_> = attacks
                    .iter()
                    .map(|(attacker, defender)| (*attacker, AttackTarget::Player(*defender)))
                    .collect();
                let result = runner
                    .declare_attackers(&declaration)
                    .expect("declaring the intended attackers must succeed");
                log.extend(result.events);
            }
            WaitingFor::DeclareAttackers { .. } => match runner.declare_attackers(&[]) {
                Ok(result) => log.extend(result.events),
                Err(_) => break,
            },
            WaitingFor::DeclareBlockers { .. } => match runner.declare_blockers(&[]) {
                Ok(result) => log.extend(result.events),
                Err(_) => break,
            },
            WaitingFor::Priority { .. } => match runner.pass_holding_team() {
                Ok(events) => log.extend(events),
                Err(_) => break,
            },
            WaitingFor::OrderTriggers { triggers, .. } => {
                let order: Vec<usize> = (0..triggers.len()).collect();
                match runner.act(GameAction::OrderTriggers { order }) {
                    Ok(result) => log.extend(result.events),
                    Err(_) => break,
                }
            }
            _ => break,
        }
    }
    (attacked && reached_end_of_combat, log)
}

/// CR 702.16i + CR 615.13: simultaneous combat damage from two opponents is two
/// prevention applications, not one. P0 controls the real-text Absolute Virtue
/// and Selfless Squire, and P2 and P3 each attack P0 with an unblocked 1/1. The
/// batch publishes one `DamagePrevented` per opponent, so P0's team loses no
/// life and the Squire triggers twice.
#[test]
fn two_opponents_simultaneous_attacks_are_two_prevention_applications() {
    let mut sc = board();
    let virtue = absolute_virtue(&mut sc, P0);
    let squire = add_squire(&mut sc);
    // Printed {G}; the cost is set after the builder's internal Oracle parse.
    sc.add_enchantment_from_oracle(P0, "Hardened Scales", HARDENED_SCALES_TEXT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        });
    let teammate_creature = sc.add_creature(P1, "Teammate Bear", 1, 1).id();
    let p2_attacker = sc.add_creature(P2, "Opponent Two Bear", 1, 1).id();
    let p3_attacker = sc.add_creature(P3, "Opponent Three Bear", 1, 1).id();
    let mut runner = build_layered(sc);
    make_team_b_active(&mut runner);

    let virtue_obj = &runner.state().objects[&virtue];
    assert!(
        virtue_obj
            .base_static_definitions
            .iter()
            .any(|definition| matches!(
                &definition.mode,
                StaticMode::PlayerProtection(ProtectionTarget::FromPlayer(ControllerRef::Opponent))
            )),
        "reach guard: Absolute Virtue parses its player protection"
    );
    assert!(
        virtue_obj
            .abilities
            .iter()
            .all(|ability| !matches!(&*ability.effect, Effect::Unimplemented { .. })),
        "reach guard: Absolute Virtue parses with zero Unimplemented"
    );
    assert!(
        runner.state().objects[&squire]
            .base_trigger_definitions
            .iter()
            .any(|definition| definition.mode == TriggerMode::DamagePreventedOnce),
        "reach guard: Selfless Squire's prevention trigger parses"
    );
    assert!(
        !engine::game::static_abilities::player_protection_from(
            runner.state(),
            P0,
            Some(teammate_creature),
        ),
        "CR 102.3: a teammate's creature is not an opponent's source"
    );

    let life_before = team_life_total(runner.state(), P0);
    runner.advance_to_combat();
    let (ran, log) = run_combat_two_team(&mut runner, &[(p2_attacker, P0), (p3_attacker, P0)]);
    assert!(ran, "stall guard: combat must actually have run");

    assert_eq!(
        team_life_total(runner.state(), P0),
        life_before,
        "both opponents' damage must be prevented"
    );
    assert_eq!(
        prevented_pairs(&log),
        vec![(TargetRef::Player(P0), 1), (TargetRef::Player(P0), 1)],
        "CR 702.16i: two opponents publish two applications of 1; the old \
         shared Opponent key merged them into one application of 2"
    );
    assert_eq!(
        counters_on(&runner, squire),
        4,
        "two triggers of 1 each, plus 1 per trigger from Hardened Scales"
    );
}

/// CR 702.16i + CR 615.13: two attackers from the SAME opponent resolve to the
/// same concrete controller key, so the batch publishes ONE application of 2
/// and the Squire triggers once.
#[test]
fn two_attackers_from_one_opponent_are_one_prevention_application() {
    let mut sc = board();
    absolute_virtue(&mut sc, P0);
    let squire = add_squire(&mut sc);
    // Printed {G}; the cost is set after the builder's internal Oracle parse.
    sc.add_enchantment_from_oracle(P0, "Hardened Scales", HARDENED_SCALES_TEXT)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        });
    let attacker_a = sc.add_creature(P2, "Opponent Two Bear A", 1, 1).id();
    let attacker_b = sc.add_creature(P2, "Opponent Two Bear B", 1, 1).id();
    let mut runner = build_layered(sc);
    make_team_b_active(&mut runner);

    let life_before = team_life_total(runner.state(), P0);
    runner.advance_to_combat();
    let (ran, log) = run_combat_two_team(&mut runner, &[(attacker_a, P0), (attacker_b, P0)]);
    assert!(ran, "stall guard: combat must actually have run");

    assert_eq!(
        team_life_total(runner.state(), P0),
        life_before,
        "both attackers' damage must be prevented"
    );
    assert_eq!(
        prevented_pairs(&log),
        vec![(TargetRef::Player(P0), 2)],
        "two sources of one opponent share one application"
    );
    assert_eq!(
        counters_on(&runner, squire),
        3,
        "one trigger of 2, plus 1 from Hardened Scales"
    );
}

/// CR 108.4a + CR 109.4 + CR 702.16k: Ghost-Lit Raider's Channel cost discards
/// it from hand, so when its damage resolves the source is the card in the
/// graveyard (CR 400.7j), which has no controller. Vassal's
/// Duty redirects 1 of the 4 damage to the protected player P0; the discarded
/// card's owner is the activator P2, an opponent, so P0's protection prevents
/// the redirected point. The remaining 3 damage stays on the legendary
/// creature.
#[test]
fn redirected_channel_damage_from_a_discarded_card_is_prevented() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut sc = board();
    let virtue = absolute_virtue(&mut sc, P0);
    let duty = sc.add_real_card(P0, "Vassal's Duty", Zone::Battlefield, db);
    let raider = sc.add_real_card(P2, "Ghost-Lit Raider", Zone::Hand, db);
    // Vassal's Duty costs {1}; the Channel ability costs {3}{R}.
    sc.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::White, ObjectId(0), false, vec![])],
    );
    sc.with_mana_pool(
        P2,
        (0..4)
            .map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = build_layered(sc);

    let virtue_obj = &runner.state().objects[&virtue];
    assert!(
        virtue_obj
            .base_static_definitions
            .iter()
            .any(|definition| matches!(
                &definition.mode,
                StaticMode::PlayerProtection(ProtectionTarget::FromPlayer(ControllerRef::Opponent))
            )),
        "reach guard: Absolute Virtue parses its player protection"
    );
    assert!(
        matches!(
            &*runner.state().objects[&duty].abilities[0].effect,
            Effect::CreateDamageReplacement { .. }
        ),
        "reach guard: Vassal's Duty parses its redirection ability"
    );
    let channel = runner.state().objects[&raider]
        .abilities
        .iter()
        .position(|ability| {
            ability.activation_zone == Some(Zone::Hand)
                && matches!(&*ability.effect, Effect::DealDamage { .. })
        })
        .expect("reach guard: Ghost-Lit Raider's Channel ability parsed");

    // CR 601.2h + CR 602.2b: install the redirect before the damage is dealt.
    runner.activate(duty, 0).target_object(virtue).resolve();
    settle(&mut runner);

    // CR 400.7: the announced (hand) incarnation, captured before the discard.
    let announced = runner.state().objects[&raider].incarnation;
    pass_priority_to(&mut runner, P2);
    let life_before = team_life_total(runner.state(), P0);
    runner
        .activate(raider, channel)
        .target_object(virtue)
        .resolve();
    settle(&mut runner);

    assert_eq!(
        runner.state().objects[&raider].zone,
        Zone::Graveyard,
        "reach guard: the Channel cost discarded the card"
    );
    assert_ne!(
        runner.state().objects[&raider].incarnation,
        announced,
        "CR 400.7: the discard made a new object at the same id"
    );
    assert!(
        runner
            .state()
            .lki_by_incarnation
            .get(&raider)
            .is_some_and(|history| history.contains_key(&announced)),
        "CR 608.2b: the card is on record as it last existed in the hand"
    );
    assert_eq!(
        runner
            .state()
            .damage_dealt_this_turn
            .iter()
            .map(|damage| (damage.source_id, damage.source_incarnation))
            .collect::<Vec<_>>(),
        [(raider, Some(runner.state().objects[&raider].incarnation))],
        "CR 400.7j: the card in the graveyard deals the damage"
    );
    assert_eq!(
        runner.state().objects[&virtue].damage_marked(Reader::Outside),
        3,
        "reach guard: the redirect took 1 of the 4 damage; 3 stays on the creature"
    );
    assert_eq!(
        team_life_total(runner.state(), P0),
        life_before,
        "CR 702.16e: the discarded channel card's owner is an opponent, so the \
         redirected point is prevented"
    );
}
