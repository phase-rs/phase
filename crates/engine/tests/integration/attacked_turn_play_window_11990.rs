//! Issue #11990: "During any turn you attacked with <X>, you may play/cast that
//! card" is one continuous effect created when the ability resolves (CR 611.2a).
//! It states no ending, so it lasts while the card stays exiled (CR 400.7 ends
//! it when the card leaves exile). The phrase "during any turn <condition>" is
//! a window: the permission authorizes a play (CR 601.3) only on a turn the
//! condition holds, re-evaluated at each play attempt. A false condition closes
//! the window without ending the effect, so the card is playable on any later
//! turn the condition holds again.
//!
//! Two bindings are fixed when the grant is made:
//!   * "you" is the player the permission was granted to (CR 113.1b + CR 109.5),
//!     even after the source changes controller (CR 613.1b).
//!   * "this creature" (Goblin Researcher) is the exact object that made the
//!     grant (CR 400.7): a Researcher that dies and is recast is a new object.
//!
//! Every class card is staged from its verbatim Oracle text; Rahilda, a
//! daybound double-faced card, is loaded from the integration card fixture.

use engine::ai_support::legal_actions;
use engine::database::card_db::CardDatabase;
use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::ability::{CardPlayMode, CastingPermission, ManaSpendPermission, PlayWindow};
use engine::types::actions::GameAction;
use engine::types::game_state::{GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

// --- Class cards (verbatim Oracle text) ---------------------------------------

const NEYALI: &str = "Attacking tokens you control have double strike.\nWhenever one or more tokens you control attack a player, exile the top card of your library. During any turn you attacked with a token, you may play that card.";
const BOROS_STRIKE_CAPTAIN: &str = "Battalion \u{2014} Whenever this creature and at least two other creatures attack, exile the top card of your library. During any turn you attacked with three or more creatures, you may play that card.";
const GOBLIN_RESEARCHER: &str = "When this creature enters, exile the top card of your library. During any turn you attacked with this creature, you may play that card.";
const NERIV: &str = "Flying, deathtouch\nWhen Neriv enters, create two 1/1 red Goblin creature tokens.\nWhenever Neriv attacks, exile a number of cards from the top of your library equal to the number of differently named tokens you control. During any turn you attacked with a commander, you may play those cards.";

// --- Non-class cards (verbatim Oracle text) -----------------------------------

const LAVA_SPIKE: &str = "Lava Spike deals 3 damage to target player or planeswalker.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const DIVINATION: &str = "Draw two cards.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const RAISE_DEAD: &str = "Return target creature card from your graveyard to your hand.";
const CONTROL_MAGIC: &str = "Enchant creature\nYou control enchanted creature.";

/// Library filler beneath the seeded card, enough for every draw step a test
/// crosses.
const FILLER: [&str; 10] = ["Filler"; 10];

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed integration card fixture loads")
}

// --- Staging ------------------------------------------------------------------

fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &FILLER);
    }
    scenario
}

fn seed_lava_spike(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P0, "Lava Spike", false)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .from_oracle_text(LAVA_SPIKE)
        .id()
}

fn seed_shock(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P0, "Shock", true)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .from_oracle_text(SHOCK)
        .id()
}

fn seed_lightning_bolt(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_library_top(P0, "Lightning Bolt", true)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .from_oracle_text(LIGHTNING_BOLT)
        .id()
}

fn bolt_in_hand(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Lightning Bolt", true, LIGHTNING_BOLT)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .id()
}

fn goblin_researcher_in_hand(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand_from_oracle(P0, "Goblin Researcher", 3, 3, GOBLIN_RESEARCHER)
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{R}"))
        .with_subtypes(vec!["Goblin", "Wizard"])
        .id()
}

fn mountains(scenario: &mut GameScenario, player: PlayerId, count: usize) {
    for _ in 0..count {
        scenario.add_basic_land(player, ManaColor::Red);
    }
}

/// Fixture setup: mark staged creatures as tokens (CR 111.1).
fn make_tokens(runner: &mut GameRunner, tokens: &[ObjectId]) {
    for token in tokens {
        runner.state_mut().objects.get_mut(token).unwrap().is_token = true;
    }
}

// --- Turn driving -------------------------------------------------------------

/// Pass priority and answer turn-structure prompts until `stop` holds.
/// Declare-attackers and declare-blockers prompts reached on the way are
/// answered with no attackers / no blockers; a test that attacks or blocks
/// stops at that prompt and answers it itself.
fn drive_until(runner: &mut GameRunner, stop: impl Fn(&GameState) -> bool) {
    for _ in 0..4000 {
        let state = runner.state();
        if stop(state) {
            return;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
                continue;
            }
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!(
                "unexpected prompt on turn {} in {:?}: {other:?}",
                state.turn_number, state.phase
            ),
        };
        runner.act(action).expect("turn structure advances");
    }
    panic!("the stop condition was never reached");
}

fn declaring_attackers(turn: u32) -> impl Fn(&GameState) -> bool {
    move |state| {
        state.turn_number == turn
            && matches!(state.waiting_for, WaitingFor::DeclareAttackers { .. })
    }
}

fn priority_in(turn: u32, phase: Phase, player: PlayerId) -> impl Fn(&GameState) -> bool {
    move |state| {
        state.turn_number == turn
            && state.phase == phase
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { player: p } if p == player)
    }
}

/// CR 508.1a: declare `attackers` against P1, then resolve the attack
/// triggers. A trigger whose resolution opens any prompt fails the test: the
/// window grant is made at resolution, never a cast offered at resolution.
fn attack(runner: &mut GameRunner, attackers: &[ObjectId]) {
    let attacks = attackers
        .iter()
        .map(|attacker| (*attacker, AttackTarget::Player(P1)))
        .collect::<Vec<_>>();
    runner
        .declare_attackers(&attacks)
        .expect("attackers are declared");
    resolve_stack(runner);
}

fn resolve_stack(runner: &mut GameRunner) {
    for _ in 0..64 {
        let state = runner.state();
        match &state.waiting_for {
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            WaitingFor::Priority { .. } if state.stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass");
            }
            other => panic!("trigger resolution must not prompt: {other:?}"),
        }
    }
    panic!("the stack did not empty");
}

// --- Observation --------------------------------------------------------------

fn can_cast(state: &GameState, card: ObjectId) -> bool {
    legal_actions(state).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == card),
    )
}

fn can_play_land(state: &GameState, card: ObjectId) -> bool {
    legal_actions(state).iter().any(
        |action| matches!(action, GameAction::PlayLand { object_id, .. } if *object_id == card),
    )
}

/// The card's windowed play grant. Reach guard for every negative: the card is
/// in exile and carries a `PlayFromExile` grant with a play window for
/// `grantee`, so the window gate, not a missing grant, is what refuses.
fn window_grant(state: &GameState, card: ObjectId, grantee: PlayerId) -> &CastingPermission {
    let object = &state.objects[&card];
    assert_eq!(object.zone, Zone::Exile, "{} is exiled", object.name);
    object
        .casting_permissions
        .iter()
        .find(|permission| {
            matches!(
                permission,
                CastingPermission::PlayFromExile {
                    granted_to,
                    play_window: Some(_),
                    ..
                } if *granted_to == grantee
            )
        })
        .unwrap_or_else(|| {
            panic!(
                "{} carries a windowed grant for {grantee:?}: {:?}",
                object.name, object.casting_permissions
            )
        })
}

fn window_of(permission: &CastingPermission) -> (&PlayWindow, Option<ObjectId>) {
    let CastingPermission::PlayFromExile {
        play_window: Some(window),
        source_id,
        ..
    } = permission
    else {
        panic!("not a windowed grant: {permission:?}");
    };
    (window, *source_id)
}

fn cast_at_p1(runner: &mut GameRunner, card: ObjectId) {
    let life = runner.state().players[1].life;
    let outcome = runner.cast(card).target_player(P1).resolve();
    outcome.assert_zone(&[card], Zone::Graveyard);
    assert!(outcome.state().players[1].life < life, "the spell resolved");
}

// --- Test A: Neyali, Lava Spike — V1, V2, V9 ------------------------------------

/// CR 117.1a (Neyali ruling R17): the window does not change when the exiled
/// card can be cast. No cast is offered when the trigger resolves; the sorcery
/// is uncastable during combat and castable in the second main phase. CR 400.7
/// (R1): once cast, the card has left exile and its grant is gone.
#[test]
fn neyali_window_keeps_normal_timing_and_ends_when_the_card_leaves_exile() {
    let mut scenario = main_phase();
    let lava = seed_lava_spike(&mut scenario);
    scenario.add_creature_from_oracle(P0, "Neyali, Suns' Vanguard", 3, 3, NEYALI);
    let token_a = scenario.add_creature(P0, "Soldier", 1, 1).id();
    let token_b = scenario.add_creature(P0, "Soldier", 1, 1).id();
    mountains(&mut scenario, P0, 1);
    let mut runner = scenario.build();
    make_tokens(&mut runner, &[token_a, token_b]);
    let turn = runner.state().turn_number;

    drive_until(&mut runner, declaring_attackers(turn));
    // V1: the trigger resolves with no prompt (`attack` panics on one).
    attack(&mut runner, &[token_a, token_b]);
    window_grant(runner.state(), lava, P0);
    // CR 117.1a: a sorcery is not castable during combat.
    assert!(!can_cast(runner.state(), lava));

    // V2: castable in the second main phase of the same turn.
    drive_until(&mut runner, priority_in(turn, Phase::PostCombatMain, P0));
    assert!(can_cast(runner.state(), lava));
    cast_at_p1(&mut runner, lava);
    // V9 (CR 400.7): the card left exile, so the effect no longer applies to it.
    assert!(runner.state().objects[&lava].casting_permissions.is_empty());
}

// --- Test B: Neyali, Lightning Bolt — V3, V4 ----------------------------------

/// CR 601.3 + CR 611.2a (Neyali ruling R28): the window is closed on a turn
/// with no token attack even where instant timing allows the cast, and opens
/// again on a later turn once a token attacks.
#[test]
fn neyali_window_opens_only_on_turns_a_token_attacked() {
    let mut scenario = main_phase();
    let bolt = seed_lightning_bolt(&mut scenario);
    scenario.add_creature_from_oracle(P0, "Neyali, Suns' Vanguard", 3, 3, NEYALI);
    let token = scenario.add_creature(P0, "Soldier", 1, 1).id();
    let mountain = scenario.add_basic_land(P0, ManaColor::Red);
    let mut runner = scenario.build();
    make_tokens(&mut runner, &[token]);
    let turn = runner.state().turn_number;

    drive_until(&mut runner, declaring_attackers(turn));
    attack(&mut runner, &[token]);

    // V3: P1's turn. P0 holds priority with an untapped Mountain; CR 117.1a
    // instant timing allows the cast, so only the closed window refuses.
    drive_until(&mut runner, |state| {
        state.turn_number == turn + 1
            && matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0)
    });
    window_grant(runner.state(), bolt, P0);
    assert!(!runner.state().objects[&mountain].tapped);
    assert!(!can_cast(runner.state(), bolt));

    // V4: P0's next turn. Before attacking the window is still closed.
    drive_until(&mut runner, priority_in(turn + 2, Phase::PreCombatMain, P0));
    window_grant(runner.state(), bolt, P0);
    assert!(!can_cast(runner.state(), bolt));
    drive_until(&mut runner, declaring_attackers(turn + 2));
    attack(&mut runner, &[token]);
    // A token attacked this turn: the window opens during that combat.
    assert!(can_cast(runner.state(), bolt));
    cast_at_p1(&mut runner, bolt);
}

// --- Test C: Neyali, fresh card — V5 ------------------------------------------

/// Neyali rulings R28 + R33–R35: the window needs no source on the
/// battlefield and no surviving attacker. Neyali dies (CR 704.5g); a turn with
/// only a nontoken attack keeps the window closed; a later turn whose token
/// attacker is blocked and destroyed opens it.
#[test]
fn neyali_window_survives_its_source_and_its_attacker() {
    let mut scenario = main_phase();
    let lava = seed_lava_spike(&mut scenario);
    let neyali = scenario
        .add_creature_from_oracle(P0, "Neyali, Suns' Vanguard", 3, 3, NEYALI)
        .id();
    let token = scenario.add_creature(P0, "Soldier", 1, 1).id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    mountains(&mut scenario, P0, 1);
    let p1_bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    mountains(&mut scenario, P1, 1);
    let p1_bolt = bolt_in_hand(&mut scenario, P1);
    let mut runner = scenario.build();
    make_tokens(&mut runner, &[token]);
    let turn = runner.state().turn_number;

    drive_until(&mut runner, declaring_attackers(turn));
    attack(&mut runner, &[token]);
    window_grant(runner.state(), lava, P0);

    // Turn 2: P1 destroys Neyali (CR 704.5g).
    drive_until(&mut runner, priority_in(turn + 1, Phase::PreCombatMain, P1));
    runner.cast(p1_bolt).target_object(neyali).resolve();
    assert_eq!(runner.state().objects[&neyali].zone, Zone::Graveyard);

    // Turn 3: only a nontoken creature attacks.
    drive_until(&mut runner, declaring_attackers(turn + 2));
    attack(&mut runner, &[bears]);
    drive_until(
        &mut runner,
        priority_in(turn + 2, Phase::PostCombatMain, P0),
    );
    window_grant(runner.state(), lava, P0);
    assert!(!can_cast(runner.state(), lava));

    // Turn 5: the token attacks and is blocked and destroyed.
    drive_until(&mut runner, declaring_attackers(turn + 4));
    attack(&mut runner, &[token]);
    drive_until(&mut runner, |state| {
        matches!(state.waiting_for, WaitingFor::DeclareBlockers { .. })
    });
    runner
        .declare_blockers(&[(p1_bears, token)])
        .expect("P1 blocks the token");
    drive_until(
        &mut runner,
        priority_in(turn + 4, Phase::PostCombatMain, P0),
    );
    assert!(!runner.state().battlefield.contains(&token));
    assert!(can_cast(runner.state(), lava));
    cast_at_p1(&mut runner, lava);
}

// --- Test D: Boros Strike-Captain — V6 ----------------------------------------

/// Boros rulings R8 + R24 + R36: the count form ("three or more creatures")
/// applies on later turns after Boros leaves the battlefield, and a land is
/// played only as the turn's land play (CR 305.2).
#[test]
fn boros_window_counts_attackers_on_later_turns() {
    let mut scenario = main_phase();
    let exiled_land = scenario.add_land_to_library_top(P0, "Mountain").id();
    let boros = scenario
        .add_creature_from_oracle(P0, "Boros Strike-Captain", 3, 3, BOROS_STRIKE_CAPTAIN)
        .with_subtypes(vec!["Minotaur", "Soldier"])
        .id();
    let bears: Vec<ObjectId> = (0..3)
        .map(|_| scenario.add_creature(P0, "Grizzly Bears", 2, 2).id())
        .collect();
    let hand_land = scenario.add_land_to_hand(P0, "Mountain").id();
    mountains(&mut scenario, P1, 1);
    let p1_bolt = bolt_in_hand(&mut scenario, P1);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    drive_until(&mut runner, declaring_attackers(turn));
    attack(&mut runner, &[boros, bears[0], bears[1]]);
    window_grant(runner.state(), exiled_land, P0);

    // Turn 2: P1 destroys Boros (CR 704.5g).
    drive_until(&mut runner, priority_in(turn + 1, Phase::PreCombatMain, P1));
    runner.cast(p1_bolt).target_object(boros).resolve();
    assert_eq!(runner.state().objects[&boros].zone, Zone::Graveyard);

    // Turn 3: two attackers. The land play is available (the hand land is
    // playable), so only the closed window refuses the exiled land.
    drive_until(&mut runner, declaring_attackers(turn + 2));
    attack(&mut runner, &[bears[0], bears[1]]);
    drive_until(
        &mut runner,
        priority_in(turn + 2, Phase::PostCombatMain, P0),
    );
    window_grant(runner.state(), exiled_land, P0);
    assert!(can_play_land(runner.state(), hand_land));
    assert!(!can_play_land(runner.state(), exiled_land));

    // Turn 5: three attackers open the window.
    drive_until(&mut runner, declaring_attackers(turn + 4));
    attack(&mut runner, &bears);
    drive_until(
        &mut runner,
        priority_in(turn + 4, Phase::PostCombatMain, P0),
    );
    let card_id = runner.state().objects[&exiled_land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: exiled_land,
            card_id,
        })
        .expect("the exiled land is played");
    assert_eq!(runner.state().objects[&exiled_land].zone, Zone::Battlefield);
}

// --- Test E: two Goblin Researchers — V7 --------------------------------------

/// Goblin Researcher ruling R14: each Researcher's effect is independent;
/// attacking with one does not open the window of the card the other exiled.
#[test]
fn goblin_researcher_window_names_its_own_researcher() {
    let mut scenario = main_phase();
    let exiled_by_b = seed_shock(&mut scenario);
    // Drawn on turn 3, before B's trigger exiles the next card.
    scenario.add_card_to_library_top(P0, "Filler");
    let exiled_by_a = seed_lava_spike(&mut scenario);
    let researcher_a = goblin_researcher_in_hand(&mut scenario);
    let researcher_b = goblin_researcher_in_hand(&mut scenario);
    mountains(&mut scenario, P0, 4);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    runner.cast(researcher_a).resolve();
    resolve_stack(&mut runner);
    window_grant(runner.state(), exiled_by_a, P0);

    drive_until(&mut runner, priority_in(turn + 2, Phase::PreCombatMain, P0));
    runner.cast(researcher_b).resolve();
    resolve_stack(&mut runner);
    let (_, b_source) = window_of(window_grant(runner.state(), exiled_by_b, P0));
    assert_eq!(b_source, Some(researcher_b));

    drive_until(&mut runner, declaring_attackers(turn + 4));
    attack(&mut runner, &[researcher_a]);
    drive_until(
        &mut runner,
        priority_in(turn + 4, Phase::PostCombatMain, P0),
    );
    window_grant(runner.state(), exiled_by_b, P0);
    assert!(!can_cast(runner.state(), exiled_by_b));
    assert!(can_cast(runner.state(), exiled_by_a));
    cast_at_p1(&mut runner, exiled_by_a);
}

// --- Test F: recast Goblin Researcher — V7b ------------------------------------

/// CR 400.7 (Goblin Researcher ruling R14): a Researcher that dies and is
/// recast is a new object. Its attack opens the window of the card it exiled
/// as that new object, never the window of the card its earlier incarnation
/// exiled, though both grants name the same object id.
#[test]
fn recast_goblin_researcher_is_a_different_creature() {
    let mut scenario = main_phase();
    let exiled_second = seed_shock(&mut scenario);
    let exiled_first = seed_lava_spike(&mut scenario);
    let researcher = goblin_researcher_in_hand(&mut scenario);
    let bolt = bolt_in_hand(&mut scenario, P0);
    let raise_dead = scenario
        .add_spell_to_hand_from_oracle(P0, "Raise Dead", false, RAISE_DEAD)
        .with_mana_cost(parse_mtgjson_mana_cost("{B}"))
        .id();
    mountains(&mut scenario, P0, 1);
    let mut pool = vec![ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![])];
    pool.extend((0..9).map(|_| ManaUnit::new(ManaType::Red, ObjectId(0), false, vec![])));
    scenario.with_mana_pool(P0, pool);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    runner.cast(researcher).resolve();
    resolve_stack(&mut runner);
    window_grant(runner.state(), exiled_first, P0);
    // CR 704.5g: lethal damage destroys the Researcher.
    runner.cast(bolt).target_object(researcher).resolve();
    assert_eq!(runner.state().objects[&researcher].zone, Zone::Graveyard);
    runner.cast(raise_dead).target_object(researcher).resolve();
    assert_eq!(runner.state().objects[&researcher].zone, Zone::Hand);
    runner.cast(researcher).resolve();
    resolve_stack(&mut runner);

    let (first_window, first_source) = window_of(window_grant(runner.state(), exiled_first, P0));
    let (second_window, second_source) = window_of(window_grant(runner.state(), exiled_second, P0));
    // The object id alone cannot tell the two grants apart.
    assert_eq!(first_source, Some(researcher));
    assert_eq!(second_source, Some(researcher));
    assert_ne!(
        first_window.source_incarnation,
        second_window.source_incarnation
    );

    drive_until(&mut runner, declaring_attackers(turn + 2));
    attack(&mut runner, &[researcher]);
    drive_until(
        &mut runner,
        priority_in(turn + 2, Phase::PostCombatMain, P0),
    );
    window_grant(runner.state(), exiled_first, P0);
    assert!(!can_cast(runner.state(), exiled_first));
    assert!(can_cast(runner.state(), exiled_second));
    cast_at_p1(&mut runner, exiled_second);
}

// --- Test G: Goblin Researcher, land — V8 --------------------------------------

/// Goblin Researcher ruling R15 + CR 305.2: an exiled land is played only as
/// the turn's land play, even with the window open.
#[test]
fn goblin_researcher_exiled_land_needs_an_available_land_play() {
    let mut scenario = main_phase();
    let exiled_land = scenario.add_land_to_library_top(P0, "Mountain").id();
    let researcher = goblin_researcher_in_hand(&mut scenario);
    let hand_land = scenario.add_land_to_hand(P0, "Mountain").id();
    mountains(&mut scenario, P0, 4);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    runner.cast(researcher).resolve();
    resolve_stack(&mut runner);
    window_grant(runner.state(), exiled_land, P0);

    // Turn 3: the land play is spent on the hand land before attacking.
    drive_until(&mut runner, priority_in(turn + 2, Phase::PreCombatMain, P0));
    let hand_card = runner.state().objects[&hand_land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: hand_land,
            card_id: hand_card,
        })
        .expect("the hand land is played");
    drive_until(&mut runner, declaring_attackers(turn + 2));
    attack(&mut runner, &[researcher]);
    drive_until(
        &mut runner,
        priority_in(turn + 2, Phase::PostCombatMain, P0),
    );
    window_grant(runner.state(), exiled_land, P0);
    assert!(!can_play_land(runner.state(), exiled_land));

    // Turn 5: the window is open again and the land play is unused.
    drive_until(&mut runner, declaring_attackers(turn + 4));
    attack(&mut runner, &[researcher]);
    drive_until(
        &mut runner,
        priority_in(turn + 4, Phase::PostCombatMain, P0),
    );
    let card_id = runner.state().objects[&exiled_land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: exiled_land,
            card_id,
        })
        .expect("the exiled land is played");
    assert_eq!(runner.state().objects[&exiled_land].zone, Zone::Battlefield);
}

// --- Test H: Neriv, not a commander — V10 --------------------------------------

/// CR 903.3d: "you attacked with a commander" needs a commander among the
/// attackers. Neriv is not one, so its own attack leaves the window closed; a
/// later turn's commander attack opens it.
#[test]
fn neriv_window_opens_for_a_commander_attack_on_a_later_turn() {
    let mut scenario = main_phase();
    let lava = seed_lava_spike(&mut scenario);
    let neriv = scenario
        .add_creature_from_oracle(P0, "Neriv, Crackling Vanguard", 4, 4, NERIV)
        .id();
    // Two tokens with one name: one card is exiled.
    let goblin_a = scenario.add_creature(P0, "Goblin", 1, 1).id();
    let goblin_b = scenario.add_creature(P0, "Goblin", 1, 1).id();
    let isamaru = scenario
        .add_creature(P0, "Isamaru, Hound of Konda", 2, 2)
        .commander()
        .id();
    mountains(&mut scenario, P0, 1);
    let mut runner = scenario.build();
    make_tokens(&mut runner, &[goblin_a, goblin_b]);
    let turn = runner.state().turn_number;

    drive_until(&mut runner, declaring_attackers(turn));
    attack(&mut runner, &[neriv]);
    drive_until(&mut runner, priority_in(turn, Phase::PostCombatMain, P0));
    window_grant(runner.state(), lava, P0);
    assert!(!can_cast(runner.state(), lava));

    drive_until(&mut runner, declaring_attackers(turn + 2));
    attack(&mut runner, &[isamaru]);
    drive_until(
        &mut runner,
        priority_in(turn + 2, Phase::PostCombatMain, P0),
    );
    assert!(can_cast(runner.state(), lava));
    cast_at_p1(&mut runner, lava);
}

// --- Test I: Neriv as commander — V11 -----------------------------------------

/// CR 903.3d: Neriv as a commander opens the window the turn it attacks.
/// "Those cards" binds every card the trigger exiled; the window closes on a
/// turn without a commander attack and opens again on a later one.
#[test]
fn neriv_commander_window_covers_every_exiled_card() {
    let mut scenario = main_phase();
    let shock = seed_shock(&mut scenario);
    let lava = seed_lava_spike(&mut scenario);
    let neriv = scenario
        .add_creature_from_oracle(P0, "Neriv, Crackling Vanguard", 4, 4, NERIV)
        .commander()
        .id();
    // Two differently named tokens: two cards are exiled.
    let goblin = scenario.add_creature(P0, "Goblin", 1, 1).id();
    let soldier = scenario.add_creature(P0, "Soldier", 1, 1).id();
    mountains(&mut scenario, P0, 2);
    let mut runner = scenario.build();
    make_tokens(&mut runner, &[goblin, soldier]);
    let turn = runner.state().turn_number;

    drive_until(&mut runner, declaring_attackers(turn));
    attack(&mut runner, &[neriv]);
    drive_until(&mut runner, priority_in(turn, Phase::PostCombatMain, P0));
    assert!(can_cast(runner.state(), lava));
    assert!(can_cast(runner.state(), shock));

    // Turn 3: no attack.
    drive_until(
        &mut runner,
        priority_in(turn + 2, Phase::PostCombatMain, P0),
    );
    for card in [lava, shock] {
        window_grant(runner.state(), card, P0);
        assert!(!can_cast(runner.state(), card));
    }

    drive_until(&mut runner, declaring_attackers(turn + 4));
    attack(&mut runner, &[neriv]);
    drive_until(
        &mut runner,
        priority_in(turn + 4, Phase::PostCombatMain, P0),
    );
    assert!(can_cast(runner.state(), lava));
    assert!(can_cast(runner.state(), shock));
    cast_at_p1(&mut runner, lava);
    cast_at_p1(&mut runner, shock);
}

// --- Test J: Rahilda — V12 -----------------------------------------------------

/// CR 118.14 + CR 609.4b + CR 601.3: Rahilda's grant is cast-only and lets
/// mana of any color be spent to cast the card. The window opens only on a turn
/// a Wolf or Werewolf attacked.
// Corpus vintage 5.3.0+20261124: "mana of any type" → "spend mana as though it were mana of any color" (AnyColor).
#[test]
fn rahilda_window_is_cast_only_with_any_color_mana() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &FILLER);
    // P1's library: lands only, so "a nonland card … at random" is Divination.
    for _ in 0..FILLER.len() {
        scenario.add_land_to_library_top(P1, "Island");
    }
    let divination = scenario
        .add_spell_to_library_top(P1, "Divination", false)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
        .from_oracle_text(DIVINATION)
        .id();
    let rahilda = scenario.add_real_card(P0, "Rahilda, Wanted Cutthroat", Zone::Battlefield, db());
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    mountains(&mut scenario, P0, 3);
    let mut runner = scenario.build();
    let turn = runner.state().turn_number;

    drive_until(&mut runner, declaring_attackers(turn));
    attack(&mut runner, &[rahilda]);
    drive_until(&mut runner, priority_in(turn, Phase::PostCombatMain, P0));
    let permission = window_grant(runner.state(), divination, P0);
    assert!(matches!(
        permission,
        CastingPermission::PlayFromExile {
            mode: CardPlayMode::Cast,
            mana_spend_permission: Some(ManaSpendPermission::AnyColor),
            ..
        }
    ));

    // Turn 3: only a non-Wolf, non-Werewolf attacks.
    drive_until(&mut runner, declaring_attackers(turn + 2));
    attack(&mut runner, &[bears]);
    drive_until(
        &mut runner,
        priority_in(turn + 2, Phase::PostCombatMain, P0),
    );
    window_grant(runner.state(), divination, P0);
    assert!(!can_cast(runner.state(), divination));

    // Turn 5: Rahilda (a Werewolf on either face) attacks. Only red mana is
    // available, so the cast relies on the any-color concession.
    drive_until(&mut runner, declaring_attackers(turn + 4));
    attack(&mut runner, &[rahilda]);
    drive_until(
        &mut runner,
        priority_in(turn + 4, Phase::PostCombatMain, P0),
    );
    assert!(can_cast(runner.state(), divination));
    let outcome = runner.cast(divination).resolve();
    outcome.assert_zone(&[divination], Zone::Graveyard);
    outcome.assert_hand_drawn(P0, 2);
}

// --- Test K: Neyali, Control Magic — V14 ---------------------------------------

/// CR 113.1b + CR 109.5 (Neyali ruling R28): the grant's "you" is its grantee.
/// After P1 gains control of Neyali (CR 613.1b) and a P1 token attacks, the
/// window stays closed for P0; a later P0 token attack opens it.
#[test]
fn neyali_window_reads_the_grantee_after_a_control_change() {
    let mut scenario = main_phase();
    let bolt = seed_lightning_bolt(&mut scenario);
    let neyali = scenario
        .add_creature_from_oracle(P0, "Neyali, Suns' Vanguard", 3, 3, NEYALI)
        .id();
    let p0_token = scenario.add_creature(P0, "Soldier", 1, 1).id();
    mountains(&mut scenario, P0, 1);
    let p1_token = scenario.add_creature(P1, "Soldier", 1, 1).id();
    for _ in 0..4 {
        scenario.add_basic_land(P1, ManaColor::Blue);
    }
    let control_magic = scenario
        .add_enchantment_to_hand_from_oracle(P1, "Control Magic", "")
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], CONTROL_MAGIC)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{U}"))
        .id();
    let mut runner = scenario.build();
    make_tokens(&mut runner, &[p0_token, p1_token]);
    let turn = runner.state().turn_number;

    drive_until(&mut runner, declaring_attackers(turn));
    attack(&mut runner, &[p0_token]);
    window_grant(runner.state(), bolt, P0);

    // Turn 2: P1 takes Neyali and attacks P0 with a P1 token.
    drive_until(&mut runner, priority_in(turn + 1, Phase::PreCombatMain, P1));
    runner.cast(control_magic).target_object(neyali).resolve();
    assert_eq!(runner.state().objects[&neyali].controller, P1);
    drive_until(&mut runner, declaring_attackers(turn + 1));
    runner
        .declare_attackers(&[(p1_token, AttackTarget::Player(P0))])
        .expect("P1's token attacks");
    resolve_stack(&mut runner);
    assert!(runner
        .state()
        .attacker_declarations_this_turn
        .iter()
        .any(|record| record.object_id == p1_token));
    window_grant(runner.state(), bolt, P0);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    assert!(!can_cast(runner.state(), bolt));
    drive_until(
        &mut runner,
        |state| matches!(state.waiting_for, WaitingFor::Priority { player } if player == P0),
    );
    assert_eq!(runner.state().turn_number, turn + 1);
    assert!(!can_cast(runner.state(), bolt));

    // Turn 3: P0's token attacks.
    drive_until(&mut runner, declaring_attackers(turn + 2));
    attack(&mut runner, &[p0_token]);
    assert!(can_cast(runner.state(), bolt));
    cast_at_p1(&mut runner, bolt);
}
