//! Regression: GitHub issue #11960 — casting Time Spiral in a Commander game
//! (1) asked for a target and (2) hit the engine's resolution-stack invariant
//! ("more than one continuation sits between a batch-awaiting ChangeZone marker
//! and its batch").
//!
//! 1. "You untap up to six lands." (CR 115.10a + CR 608.2d) is the controller-
//!    subject spelling of Frantic Search's non-targeted "up to N" pick; it must
//!    be chosen on resolution, not announced as a target on cast.
//! 2. CR 903.9b: a commander in a hand being shuffled into the library pauses
//!    the all-player wheel on a replacement choice while the post-scope
//!    "untap" instruction is still queued. That tail must join the one
//!    continuation already above the batch-awaiting marker rather than become a
//!    second one.
//! 3. CR 101.2 + CR 608.2d: a land that can't become untapped (Dryad Arbor
//!    under Blossombind) is not a legal pick.
//!
//! Every cast here goes through the public `CastSpell` action with manual
//! payment, and the test asserts the exact prompt at each boundary, so a
//! cast-time `TargetSelection` prompt (even one that accepts zero targets)
//! fails the test instead of being answered by a driver.

use engine::ai_support::legal_actions_full;
use engine::game::effects::attach::attach_to;
use engine::game::scenario::GameRunner;
use engine::game::scenario::{GameScenario, P0, P1};
use engine::parser::oracle_effect::parse_effect_chain;
use engine::types::ability::{AbilityKind, Effect, EffectKind, TargetChoiceTiming};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);
const TIME_SPIRAL_ORACLE: &str = "Exile Time Spiral. Each player shuffles their hand and graveyard into their library, then draws seven cards. You untap up to six lands.";
const BLOSSOMBIND_ORACLE: &str = "Enchant creature\nWhen this Aura enters, tap enchanted creature.\nEnchanted creature can't become untapped and can't have counters put on it.";

/// "You untap up to six lands." is a resolution-time, up-to-six choice, never a
/// cast-time target slot.
#[test]
fn time_spiral_untap_is_a_resolution_choice() {
    let parsed = parse_effect_chain("You untap up to six lands.", AbilityKind::Spell);
    assert!(matches!(parsed.effect.as_ref(), Effect::SetTapState { .. }));
    assert_eq!(parsed.target_choice_timing, TargetChoiceTiming::Resolution);
    assert!(parsed.multi_target.is_some());
}

/// Time Spiral with its printed mana cost, {4}{U}{U} (CR 601.2f).
fn add_time_spiral(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Time Spiral", false, TIME_SPIRAL_ORACLE)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Blue],
            generic: 4,
        })
        .id()
}

/// CR 601.2g: activate `land`'s mana ability through the action the engine
/// offers while the spell's payment is open.
fn tap_land_for_mana(runner: &mut GameRunner, land: ObjectId) {
    let (_, _, grouped) = legal_actions_full(runner.state());
    let selection = grouped
        .get(&land)
        .into_iter()
        .flatten()
        .find_map(|action| match action {
            GameAction::TapLandForMana { selection } => Some(selection.clone()),
            _ => None,
        })
        .expect("the engine offers the Island's mana ability while paying");
    runner
        .act(GameAction::TapLandForMana { selection })
        .expect("tap the Island for mana");
}

/// The cast is mid-payment: no target prompt of any shape, just the payment
/// window for P0's spell.
fn assert_paying(runner: &GameRunner, step: &str) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ),
        "{step}: CR 115.10a + CR 601.2c: the cast announces no target, so the \
         only prompt is P0's mana payment, got {:?}",
        runner.state().waiting_for
    );
}

/// Cast Time Spiral through the public `CastSpell` action with manual payment,
/// tapping exactly `payment` for {4}{U}{U}, and assert each boundary: payment
/// opens directly after the announcement, stays open while mana is produced,
/// and finishing it puts the spell on the stack with P0 holding priority.
fn cast_time_spiral(runner: &mut GameRunner, spiral: ObjectId, payment: &[ObjectId]) {
    assert_eq!(payment.len(), 6, "{{4}}{{U}}{{U}} is paid with six Islands");
    let card_id = runner.state().objects[&spiral].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spiral,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Manual,
        })
        .expect("Time Spiral can be cast");
    assert_paying(runner, "after the announcement");
    for (i, land) in payment.iter().enumerate() {
        tap_land_for_mana(runner, *land);
        assert_paying(runner, &format!("after tapping Island {}", i + 1));
    }
    runner
        .act(GameAction::PassPriority)
        .expect("six blue mana pays {4}{U}{U}");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P0 }
        ),
        "the paid spell is on the stack and P0 has priority, got {:?}",
        runner.state().waiting_for
    );
    let entry = runner
        .state()
        .stack
        .last()
        .expect("Time Spiral is on the stack");
    assert_eq!(entry.id, spiral);
    assert!(
        entry.ability().expect("a spell ability").targets.is_empty(),
        "no announced targets"
    );
    for land in payment {
        assert!(runner.state().objects[land].tapped, "{land:?} paid");
    }
    assert_eq!(
        runner.state().players[0].mana_pool.units().count(),
        0,
        "the payment used all six mana"
    );
}

/// CR 117.4: every player passes in succession with Time Spiral on top, so it
/// begins to resolve. Stops at the first non-priority prompt.
fn pass_until_spiral_resolves(runner: &mut GameRunner, spiral: ObjectId) {
    for _ in 0..8 {
        let on_stack = runner.state().stack.iter().any(|entry| entry.id == spiral);
        if !on_stack || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("each player passes");
    }
    panic!("Time Spiral never resolved");
}

/// Everything a test needs once the real cast has paused at the untap prompt.
struct UntapPrompt {
    runner: GameRunner,
    spiral: ObjectId,
    commander: ObjectId,
    /// The six Islands tapped to pay {4}{U}{U}.
    paid_lands: Vec<ObjectId>,
    /// The caster's Island that was already tapped before the cast.
    pre_tapped_land: ObjectId,
    /// An opponent's land, tapped before the cast.
    opponent_land: ObjectId,
    /// The caster's Island the payment left untapped.
    untapped_land: ObjectId,
}

impl UntapPrompt {
    /// Every tapped land on the battlefield: eight, two more than the cap.
    fn tapped_lands(&self) -> Vec<ObjectId> {
        let mut lands = self.paid_lands.clone();
        lands.push(self.pre_tapped_land);
        lands.push(self.opponent_land);
        lands.sort();
        lands
    }
}

/// Cast Time Spiral in a 3-player Commander game, with the commander in the
/// NONFINAL seat P1, and advance to the untap prompt. The prompt must only
/// appear after every seat has finished its draw.
fn cast_to_untap_prompt() -> UntapPrompt {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spiral = add_time_spiral(&mut scenario);
    // Eight Islands: six pay for the spell, one starts tapped, one stays up.
    let islands: Vec<_> = (0..8)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    let paid_lands = islands[..6].to_vec();
    let pre_tapped_land = islands[6];
    let untapped_land = islands[7];
    let opponent_land = scenario.add_basic_land(P1, ManaColor::Blue);
    for player in [P0, P1, P2] {
        for i in 0..2 {
            scenario.add_card_to_hand(player, &format!("P{} hand {i}", player.0));
        }
        for i in 0..10 {
            scenario.add_card_to_library_top(player, &format!("P{} library {i}", player.0));
        }
    }
    let commander = scenario.add_card_to_hand(P1, "P1 Commander");
    let mut runner = scenario.build();
    runner.state_mut().format_config = FormatConfig::freeform_commander();
    runner
        .state_mut()
        .objects
        .get_mut(&commander)
        .unwrap()
        .is_commander = true;
    for land in [pre_tapped_land, opponent_land] {
        runner.state_mut().objects.get_mut(&land).unwrap().tapped = true;
    }

    cast_time_spiral(&mut runner, spiral, &paid_lands);
    pass_until_spiral_resolves(&mut runner, spiral);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P1, .. }
        ),
        "the commander's zone-change replacement is the only prompt: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("commander replacement choice is accepted");

    // CR 608.2d: the untap prompt follows the completed wheel, never interrupts it.
    for p in [P0, P1, P2] {
        assert_eq!(
            runner.state().players[p.0 as usize].cards_drawn_this_turn,
            7,
            "seat {p:?} finished drawing before the untap prompt"
        );
    }
    assert_eq!(runner.state().objects[&spiral].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&commander].zone, Zone::Command);
    assert!(!runner.state().objects[&untapped_land].tapped);
    UntapPrompt {
        runner,
        spiral,
        commander,
        paid_lands,
        pre_tapped_land,
        opponent_land,
        untapped_land,
    }
}

/// The untap prompt: untap kind, the caster chooses, up to six, from exactly
/// `expected` (sorted).
fn assert_untap_prompt(runner: &GameRunner, spiral: ObjectId, expected: &[ObjectId]) {
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        count,
        min_count,
        up_to,
        effect_kind,
        zone,
        source_id,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected untap prompt: {:?}", runner.state().waiting_for);
    };
    assert_eq!(*player, P0, "the caster chooses");
    assert_eq!(*effect_kind, EffectKind::Untap);
    assert_eq!(*zone, Zone::Battlefield);
    assert_eq!(*source_id, spiral);
    assert_eq!((*count, *min_count, *up_to), (6, 0, true), "up to six");
    let mut offered = cards.clone();
    offered.sort();
    assert_eq!(offered, expected, "the offered lands");
}

/// Every tapped land of any controller is offered; the untapped Island is not.
fn assert_commander_untap_prompt(p: &UntapPrompt) {
    assert_untap_prompt(&p.runner, p.spiral, &p.tapped_lands());
    assert!(!p.runner.state().objects[&p.untapped_land].tapped);
}

/// Upper-bound selection: six lands, including the opponent's tapped land.
#[test]
fn time_spiral_untaps_six_including_an_opponents_land() {
    let mut p = cast_to_untap_prompt();
    assert_commander_untap_prompt(&p);
    let picks: Vec<_> = std::iter::once(p.opponent_land)
        .chain(p.paid_lands.iter().copied().take(5))
        .collect();
    p.runner
        .act(GameAction::SelectCards {
            cards: picks.clone(),
        })
        .expect("six-land selection is accepted");
    let state = p.runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    for id in &picks {
        assert!(!state.objects[id].tapped, "{id:?} untapped");
    }
    assert!(
        state.objects[&p.paid_lands[5]].tapped,
        "pick six, not seven"
    );
    assert!(state.objects[&p.pre_tapped_land].tapped, "not picked");
    assert!(!state.objects[&p.untapped_land].tapped);
    assert_eq!(state.objects[&p.commander].zone, Zone::Command);
}

/// Seven picks exceed the cap of six, though eight tapped lands are offered.
#[test]
fn time_spiral_rejects_a_seventh_pick() {
    let mut p = cast_to_untap_prompt();
    let seven: Vec<_> = p.tapped_lands().into_iter().take(7).collect();
    assert!(p
        .runner
        .act(GameAction::SelectCards { cards: seven })
        .is_err());
    assert_commander_untap_prompt(&p);
}

/// CR 701.26b + CR 608.2d: an untapped land cannot be picked.
#[test]
fn time_spiral_rejects_an_untapped_land() {
    let mut p = cast_to_untap_prompt();
    let cards = vec![p.paid_lands[0], p.untapped_land];
    assert!(p.runner.act(GameAction::SelectCards { cards }).is_err());
    assert_commander_untap_prompt(&p);
}

/// "Up to": a partial and an empty selection are both legal.
#[test]
fn time_spiral_accepts_partial_and_empty_selection() {
    let mut p = cast_to_untap_prompt();
    let one = p.opponent_land;
    p.runner
        .act(GameAction::SelectCards { cards: vec![one] })
        .expect("partial selection is accepted");
    assert!(!p.runner.state().objects[&one].tapped);
    for id in &p.paid_lands {
        assert!(p.runner.state().objects[id].tapped);
    }

    let mut p = cast_to_untap_prompt();
    p.runner
        .act(GameAction::SelectCards { cards: vec![] })
        .expect("empty selection is accepted");
    assert!(matches!(
        p.runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    for id in p.tapped_lands() {
        assert!(p.runner.state().objects[&id].tapped, "nothing untapped");
    }
}

/// CR 101.2 + CR 608.2d: P1's Dryad Arbor (a Land Creature) is tapped and
/// enchanted by Blossombind ("Enchanted creature can't become untapped"), so
/// untapping it is impossible. Time Spiral leaves it out of the prompt and
/// rejects its ID, while P1's tapped Island stays a legal pick.
#[test]
fn time_spiral_excludes_a_land_that_cant_become_untapped() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let spiral = add_time_spiral(&mut scenario);
    let islands: Vec<_> = (0..6)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Blue))
        .collect();
    let opponent_island = scenario.add_basic_land(P1, ManaColor::Blue);
    let arbor = scenario
        .add_creature(P1, "Dryad Arbor", 1, 1)
        .as_land()
        .as_creature()
        .with_subtypes(vec!["Forest", "Dryad"])
        .id();
    let aura = scenario
        .add_enchantment_from_oracle(P1, "Blossombind", BLOSSOMBIND_ORACLE)
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], BLOSSOMBIND_ORACLE)
        .id();
    for player in [P0, P1] {
        for i in 0..8 {
            scenario.add_card_to_library_top(player, &format!("P{} library {i}", player.0));
        }
    }
    let mut runner = scenario.build();
    attach_to(runner.state_mut(), aura, arbor);
    for land in [arbor, opponent_island] {
        runner.state_mut().objects.get_mut(&land).unwrap().tapped = true;
    }
    let arbor_types = &runner.state().objects[&arbor].card_types.core_types;
    assert!(
        arbor_types.contains(&engine::types::card_type::CoreType::Land)
            && arbor_types.contains(&engine::types::card_type::CoreType::Creature),
        "reach: Dryad Arbor is a Land Creature"
    );

    cast_time_spiral(&mut runner, spiral, &islands);
    pass_until_spiral_resolves(&mut runner, spiral);

    let mut expected = islands.clone();
    expected.push(opponent_island);
    expected.sort();
    assert_untap_prompt(&runner, spiral, &expected);

    assert!(
        runner
            .act(GameAction::SelectCards { cards: vec![arbor] })
            .is_err(),
        "the enchanted Dryad Arbor can't become untapped, so it isn't a legal pick"
    );
    assert_untap_prompt(&runner, spiral, &expected);

    runner
        .act(GameAction::SelectCards {
            cards: vec![opponent_island],
        })
        .expect("an opponent's tapped Island is a legal pick");
    let state = runner.state();
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    assert!(
        !state.objects[&opponent_island].tapped,
        "the Island untapped"
    );
    assert!(state.objects[&arbor].tapped, "the Arbor stays tapped");
    assert_eq!(state.objects[&spiral].zone, Zone::Exile);
}
