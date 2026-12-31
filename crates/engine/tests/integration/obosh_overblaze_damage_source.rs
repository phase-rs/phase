//! Damage doubling that names its source: "a source you control with an odd mana value"
//! (Obosh, the Preypiercer), "each time target permanent would deal damage" (Overblaze) and
//! "each time a source you control would deal damage this turn" (Dual Doomsuits). Bitter
//! Feud's source is not supported; its line must stay a gap and double nothing.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::players::team_life_total;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::parser::parse_oracle_text;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

// Verbatim Oracle text (pinned MTGJSON AtomicCards).
const OBOSH: &str = "Companion \u{2014} Your starting deck contains only cards with odd mana values and land cards. (If this card is your chosen companion, you may put it into your hand from outside the game for {3} as a sorcery.)\nIf a source you control with an odd mana value would deal damage to a permanent or player, it deals double that damage to that permanent or player instead.";
const OVERBLAZE: &str = "Each time target permanent would deal damage to a permanent or player this turn, it deals double that damage to that permanent or player instead.\nSplice onto Arcane {2}{R}{R} (As you cast an Arcane spell, you may reveal this card from your hand and pay its splice cost. If you do, add this card's effects to that spell.)";
const BITTER_FEUD: &str = "As this enchantment enters, choose two players.\nIf a source controlled by one of the chosen players would deal damage to the other chosen player or a permanent that player controls, that source deals double that damage to that player or permanent instead.";
const DUAL_DOOMSUITS: &str = "Whenever you crank this Contraption, each time a source you control would deal damage this turn, it deals double that damage instead.";
const MOGG_FANATIC: &str = "Sacrifice this creature: It deals 1 damage to any target.";
const ACT_OF_TREASON: &str = "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)";
const RAY_OF_COMMAND: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";
const CLONE: &str =
    "You may have this creature enter as a copy of any creature on the battlefield.";
const PRODIGAL_PYROMANCER: &str = "{T}: This creature deals 1 damage to any target.";
const WALKING_BALLISTA: &str = "This creature enters with X +1/+1 counters on it.\n{4}: Put a +1/+1 counter on this creature.\nRemove a +1/+1 counter from this creature: It deals 1 damage to any target.";
const ENDLESS_ONE: &str = "This creature enters with X +1/+1 counters on it.";
const RAGING_GOBLIN: &str =
    "Haste (This creature can attack and {T} as soon as it comes under your control.)";
const JUDITH: &str = "Whenever you cast an instant or sorcery spell, choose one \u{2014}\n\u{2022} That spell gains deathtouch and lifelink.\n\u{2022} Create a 2/2 red Imp creature token with \"When this token dies, it deals 2 damage to each opponent.\"";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const BLAZE: &str = "Blaze deals X damage to any target.";
const LAVA_SPIKE: &str = "Lava Spike deals 3 damage to target player or planeswalker.";
const GLACIAL_RAY: &str = "Glacial Ray deals 2 damage to any target.\nSplice onto Arcane {1}{R} (As you cast an Arcane spell, you may reveal this card from your hand and pay its splice cost. If you do, add this card's effects to that spell.)";
const QUEST_FOR_PURE_FLAME: &str = "Whenever a source you control deals damage to an opponent, you may put a quest counter on this enchantment.\nRemove four quest counters from this enchantment and sacrifice it: If any source you control would deal damage to a permanent or player this turn, it deals double that damage to that permanent or player instead.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const MOMENTARY_BLINK: &str = "Exile target creature you control, then return it to the battlefield under its owner's control.\nFlashback {3}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const CARRION_FEEDER: &str =
    "This creature can't block.\nSacrifice a creature: Put a +1/+1 counter on this creature.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";

fn cost(shards: Vec<ManaCostShard>, generic: u32) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

/// P0's precombat main phase, with library cards for the draws a turn change makes. P1's
/// Forest is a second legal target for Overblaze: a lone legal target is never asked for.
fn main_phase() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Island", "Island"]);
    }
    scenario.add_basic_land(P1, ManaColor::Green);
    scenario
}

fn add_obosh(scenario: &mut GameScenario) {
    scenario
        .add_creature(P0, "Obosh, the Preypiercer", 3, 5)
        .with_subtypes(vec!["Hellion", "Horror"])
        .from_oracle_text_with_keywords(&["Companion"], OBOSH)
        .with_mana_cost(cost(
            vec![ManaCostShard::BlackRed, ManaCostShard::BlackRed],
            3,
        ));
}

fn add_hill_giant(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Hill Giant", 3, 3)
        .with_mana_cost(cost(vec![ManaCostShard::Red], 3))
        .id()
}

fn add_grizzly_bears(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(cost(vec![ManaCostShard::Green], 1))
        .id()
}

fn add_mogg_fanatic(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(player, "Mogg Fanatic", 1, 1, MOGG_FANATIC)
        .with_mana_cost(cost(vec![ManaCostShard::Red], 0))
        .id()
}

fn add_pyromancer(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_from_oracle(player, "Prodigal Pyromancer", 1, 1, PRODIGAL_PYROMANCER)
        .with_mana_cost(cost(vec![ManaCostShard::Red], 2))
        .id()
}

fn add_shock(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, "Shock", true, SHOCK)
        .with_mana_cost(cost(vec![ManaCostShard::Red], 0))
        .id()
}

fn add_overblaze(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Overblaze", true, "")
        .with_subtypes(vec!["Arcane"])
        .from_oracle_text_with_keywords(&["Splice"], OVERBLAZE)
        .with_mana_cost(cost(vec![ManaCostShard::Red], 3))
        .id()
}

fn fund(runner: &mut GameRunner, player: PlayerId, mana_type: ManaType, amount: usize) {
    for _ in 0..amount {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(player, ManaUnit::new(mana_type, ObjectId(0), false, vec![]));
    }
}

/// Resolve the stack, applying the first offered replacement whenever CR 616.1 asks for an
/// order, until a player has priority with nothing left to resolve.
fn settle(runner: &mut GameRunner) {
    for _ in 0..40 {
        let action = match &runner.state().waiting_for {
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { .. } => return,
            other => panic!("unexpected prompt while resolving: {other:?}"),
        };
        runner.act(action).expect("resolution step accepted");
    }
    panic!("the stack never emptied");
}

/// Put an Arcane spell of P0's on the stack from red mana, splicing `splice` if given, and
/// answer its target choices from `targets` in order. Every entry of `targets` must be asked
/// for, and nothing more.
fn cast_arcane(
    runner: &mut GameRunner,
    spell: ObjectId,
    mana: usize,
    splice: Option<ObjectId>,
    targets: &[TargetRef],
) {
    fund(runner, P0, ManaType::Red, mana);
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the Arcane spell can be cast");
    let mut splice = splice;
    let mut targets = targets.iter();
    for _ in 0..20 {
        let action = match &runner.state().waiting_for {
            WaitingFor::SpliceOffer { .. } => GameAction::RespondToSpliceOffer {
                card: splice.take(),
            },
            WaitingFor::TargetSelection { selection, .. } => {
                let target = targets.next().expect("one target choice per listed target");
                assert!(selection.current_legal_targets.contains(target));
                GameAction::ChooseTarget {
                    target: Some(target.clone()),
                }
            }
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt while casting: {other:?}"),
        };
        runner.act(action).expect("casting step accepted");
    }
    assert_eq!(splice, None, "the splice was offered");
    assert_eq!(targets.next(), None, "every listed target was asked for");
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
}

fn overblaze(runner: &mut GameRunner, spell: ObjectId, target: ObjectId) {
    cast_arcane(runner, spell, 4, None, &[TargetRef::Object(target)]);
    settle(runner);
}

/// Activate a damage ability at `player`; returns the life lost.
fn use_ability(runner: &mut GameRunner, source: ObjectId, index: usize, player: PlayerId) -> i32 {
    let before = runner.life(player);
    runner
        .activate(source, index)
        .target_player(player)
        .resolve();
    settle(runner);
    before - runner.life(player)
}

/// Pass priority until `player` holds it.
fn pass_to(runner: &mut GameRunner, player: PlayerId) {
    let WaitingFor::Priority { player: holder } = runner.state().waiting_for else {
        panic!("expected a priority window");
    };
    if holder != player {
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
}

fn untap(runner: &mut GameRunner, id: ObjectId) {
    runner.state_mut().objects.get_mut(&id).unwrap().tapped = false;
}

/// Attack P1 with `attackers`, unblocked, through combat damage; returns the life lost.
fn attack(runner: &mut GameRunner, attackers: &[ObjectId]) -> i32 {
    let before = runner.life(P1);
    runner.advance_to_combat();
    let attacks: Vec<_> = attackers
        .iter()
        .map(|id| (*id, AttackTarget::Player(P1)))
        .collect();
    runner
        .declare_attackers(&attacks)
        .expect("every attacker can attack");
    for _ in 0..40 {
        if matches!(
            runner.state().phase,
            Phase::EndCombat | Phase::PostCombatMain
        ) {
            return before - runner.life(P1);
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!("unexpected prompt in combat: {other:?}"),
        };
        runner.act(action).expect("combat step accepted");
    }
    panic!("combat never ended");
}

/// Pass to the opponent's next turn, stopping when P0 has priority in it.
fn to_next_turn(runner: &mut GameRunner) {
    let turn = runner.state().turn_number + 1;
    for _ in 0..80 {
        if runner.state().turn_number == turn
            && matches!(
                runner.state().waiting_for,
                WaitingFor::Priority { player } if player == P0
            )
        {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("unexpected prompt between turns: {other:?}"),
        };
        runner.act(action).expect("turn step accepted");
    }
    panic!("P0 never had priority in the next turn");
}

/// P0 passes with an empty stack, so P1 may act.
fn pass_to_opponent(runner: &mut GameRunner) {
    runner.act(GameAction::PassPriority).expect("P0 passes");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
}

/// CR 609.7c: only a source P0 controls with an odd mana value is doubled.
#[test]
fn obosh_doubles_only_your_odd_sources() {
    let mut scenario = main_phase();
    add_obosh(&mut scenario);
    let giant = add_hill_giant(&mut scenario);
    let fanatic = add_mogg_fanatic(&mut scenario, P0);
    let shock = add_shock(&mut scenario, P1);
    let mut runner = scenario.build();

    pass_to_opponent(&mut runner);
    fund(&mut runner, P1, ManaType::Red, 1);
    let shocked = runner.cast(shock).target_player(P0).resolve();
    assert_eq!(shocked.life_delta(P0), -2, "an opponent's odd source");

    // Hill Giant (mana value 4) deals 3; Mogg Fanatic (mana value 1) deals 1 doubled.
    assert_eq!(attack(&mut runner, &[giant, fanatic]), 5);
}

/// CR 202.3e: X counts at its chosen value on the stack and as 0 in play.
#[test]
fn obosh_reads_x_on_the_stack_and_zero_in_play() {
    let mut scenario = main_phase();
    add_obosh(&mut scenario);
    let blazes = [(); 2].map(|()| {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Blaze", false, BLAZE)
            .with_mana_cost(cost(vec![ManaCostShard::X, ManaCostShard::Red], 0))
            .id()
    });
    let endless = scenario
        .add_creature_to_hand_from_oracle(P0, "Endless One", 0, 0, ENDLESS_ONE)
        .with_mana_cost(cost(vec![ManaCostShard::X], 0))
        .id();
    let mut runner = scenario.build();

    fund(&mut runner, P0, ManaType::Red, 3);
    let odd = runner.cast(blazes[0]).x(2).target_player(P1).resolve();
    assert_eq!(odd.life_delta(P1), -4, "mana value 3");

    fund(&mut runner, P0, ManaType::Red, 2);
    let even = runner.cast(blazes[1]).x(1).target_player(P1).resolve();
    assert_eq!(even.life_delta(P1), -1, "mana value 2");

    fund(&mut runner, P0, ManaType::Red, 3);
    runner.cast(endless).x(3).resolve();
    assert_eq!(runner.state().objects[&endless].zone, Zone::Battlefield);
    runner
        .state_mut()
        .objects
        .get_mut(&endless)
        .unwrap()
        .summoning_sick = false;
    assert_eq!(attack(&mut runner, &[endless]), 3, "mana value 0 in play");
}

/// CR 113.7a: the Fanatic has left the battlefield when its ability deals damage.
#[test]
fn obosh_doubles_an_odd_source_that_has_left_the_battlefield() {
    let mut scenario = main_phase();
    add_obosh(&mut scenario);
    let fanatic = add_mogg_fanatic(&mut scenario, P0);
    let ballista = scenario
        .add_creature(P0, "Walking Ballista", 0, 0)
        .as_artifact_creature()
        .from_oracle_text(WALKING_BALLISTA)
        .with_mana_cost(cost(vec![ManaCostShard::X, ManaCostShard::X], 0))
        .with_plus_counters(2)
        .id();
    let mut runner = scenario.build();

    assert_eq!(use_ability(&mut runner, fanatic, 0, P1), 2);
    assert_eq!(runner.state().objects[&fanatic].zone, Zone::Graveyard);
    assert_eq!(use_ability(&mut runner, ballista, 1, P1), 1);
}

/// CR 608.2h + CR 609.7b: a sacrificed source counts under the controller it last had,
/// not under its owner.
#[test]
fn obosh_reads_a_stolen_and_sacrificed_source_under_its_last_controller() {
    let mut scenario = main_phase();
    add_obosh(&mut scenario);
    let mine = add_mogg_fanatic(&mut scenario, P0);
    let theirs = add_mogg_fanatic(&mut scenario, P1);
    let treason = scenario
        .add_spell_to_hand_from_oracle(P0, "Act of Treason", false, ACT_OF_TREASON)
        .id();
    let ray = scenario
        .add_spell_to_hand_from_oracle(P1, "Ray of Command", true, RAY_OF_COMMAND)
        .id();
    let mut runner = scenario.build();

    runner.cast(treason).target_object(theirs).resolve();
    assert_eq!(runner.state().objects[&theirs].controller, P0);
    assert_eq!(use_ability(&mut runner, theirs, 0, P1), 2);
    assert_eq!(runner.state().objects[&theirs].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&theirs].controller, P1);

    pass_to(&mut runner, P1);
    runner.cast(ray).target_object(mine).resolve();
    assert_eq!(runner.state().objects[&mine].controller, P1);
    pass_to(&mut runner, P1);
    assert_eq!(use_ability(&mut runner, mine, 0, P0), 1);
    assert_eq!(runner.state().objects[&mine].zone, Zone::Graveyard);
}

/// CR 707.2 + CR 608.2h: a Clone that was Mogg Fanatic last had mana value 1, not the 4 of
/// the card in the graveyard.
#[test]
fn obosh_reads_a_sacrificed_copy_by_the_mana_value_it_copied() {
    let mut scenario = main_phase();
    add_obosh(&mut scenario);
    let fanatic = add_mogg_fanatic(&mut scenario, P1);
    let clone = scenario
        .add_creature_to_hand_from_oracle(P0, "Clone", 0, 0, CLONE)
        .with_mana_cost(cost(vec![ManaCostShard::Blue], 3))
        .id();
    let mut runner = scenario.build();
    fund(&mut runner, P0, ManaType::Blue, 4);
    runner.cast(clone).resolve();
    loop {
        let answer = match runner.state().waiting_for {
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::CopyTargetChoice { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(fanatic)),
            },
            _ => break,
        };
        runner.act(answer).expect("Clone copies the Fanatic");
    }
    assert_eq!(runner.state().objects[&clone].name, "Mogg Fanatic");

    assert_eq!(use_ability(&mut runner, clone, 0, P1), 2);
    let clone = &runner.state().objects[&clone];
    assert_eq!(
        (clone.zone, clone.name.as_str()),
        (Zone::Graveyard, "Clone")
    );
}

/// CR 108.4a + CR 400.7j: a card channeled from its owner's hand is its owner's, although
/// P0 controlled the permanent it last was.
#[test]
fn obosh_does_not_double_a_channeled_card_you_once_controlled() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = main_phase();
    add_obosh(&mut scenario);
    let raider = scenario.add_real_card(P1, "Ghost-Lit Raider", Zone::Battlefield, db);
    let treason = scenario
        .add_spell_to_hand_from_oracle(P0, "Act of Treason", false, ACT_OF_TREASON)
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .id();
    let mut runner = scenario.build();
    let obosh = runner
        .state()
        .objects
        .values()
        .find(|object| object.name == "Obosh, the Preypiercer")
        .expect("Obosh is in play")
        .id;

    runner.cast(treason).target_object(raider).resolve();
    assert_eq!(runner.state().objects[&raider].controller, P0);
    runner.cast(unsummon).target_object(raider).resolve();
    assert!(runner.state().players[1].hand.contains(&raider));

    pass_to_opponent(&mut runner);
    fund(&mut runner, P1, ManaType::Red, 4);
    runner.activate(raider, 1).target_object(obosh).resolve();
    assert_eq!(runner.state().objects[&raider].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&obosh].damage_marked(Reader::Outside),
        4
    );
}

/// CR 102.3 + CR 108.4a: in a team game, "sources you don't control" are a teammate's too, and
/// a channeled card is its owner's although an opponent controlled the permanent it was.
#[test]
fn energy_field_prevents_channel_damage_from_everyone_but_its_controller() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let thief = PlayerId(2);
    // P0 and P1 are a team, whose priority P0 holds.
    for (protected, channeler) in [(P1, P0), (P0, thief), (P0, P0)] {
        let mut scenario =
            GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 13190);
        scenario.at_phase(Phase::PreCombatMain);
        let field = scenario.add_real_card(protected, "Energy Field", Zone::Battlefield, db);
        let pyromancer = add_pyromancer(&mut scenario, P0);
        let stolen = protected == P1;
        let zone = if stolen {
            Zone::Battlefield
        } else {
            Zone::Hand
        };
        let sniper = scenario.add_real_card(channeler, "Twinshot Sniper", zone, db);
        let ray = scenario
            .add_spell_to_hand_from_oracle(thief, "Ray of Command", true, RAY_OF_COMMAND)
            .id();
        let unsummon = scenario
            .add_spell_to_hand_from_oracle(thief, "Unsummon", true, UNSUMMON)
            .id();
        let mut runner = scenario.build();
        if stolen {
            pass_team_to(&mut runner, thief);
            runner.cast(ray).target_object(sniper).resolve();
            assert_eq!(runner.state().objects[&sniper].controller, thief);
            pass_team_to(&mut runner, thief);
            runner.cast(unsummon).target_object(sniper).resolve();
            assert_eq!(runner.state().objects[&sniper].zone, Zone::Hand);
        }

        pass_team_to(&mut runner, channeler);
        fund(&mut runner, channeler, ManaType::Red, 2);
        let before = team_life_total(runner.state(), protected);
        let channel = channel_ability(&runner, sniper);
        runner
            .activate(sniper, channel)
            .target_player(protected)
            .resolve();
        settle(&mut runner);
        assert_eq!(runner.state().objects[&sniper].zone, Zone::Graveyard);
        // The controller's own card also went to their graveyard, so the Field is gone.
        let own = channeler == protected;
        assert_eq!(runner.state().battlefield.contains(&field), !own);
        assert_eq!(
            before - team_life_total(runner.state(), protected),
            if own { 2 } else { 0 },
            "channeled by {channeler:?}"
        );

        if !own {
            // P0's Pyromancer is a teammate's source for P1, and P0's own is not prevented.
            pass_team_to(&mut runner, P0);
            runner
                .activate(pyromancer, 0)
                .target_player(protected)
                .resolve();
            assert!(runner.state().battlefield.contains(&field));
            assert_eq!(
                before - team_life_total(runner.state(), protected),
                i32::from(protected == P0)
            );
        }
    }
}

/// CR 108.4a: the source of the damage is the card in P0's graveyard, which is P0's although
/// P1 controlled the permanent it last was.
#[test]
fn quest_for_pure_flame_counts_channel_damage_from_a_card_an_opponent_once_controlled() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = main_phase();
    let quest = scenario
        .add_enchantment_from_oracle(P0, "Quest for Pure Flame", QUEST_FOR_PURE_FLAME)
        .id();
    let sniper = scenario.add_real_card(P0, "Twinshot Sniper", Zone::Battlefield, db);
    let ray = scenario
        .add_spell_to_hand_from_oracle(P1, "Ray of Command", true, RAY_OF_COMMAND)
        .id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P1, "Unsummon", true, UNSUMMON)
        .id();
    let mut runner = scenario.build();
    pass_to(&mut runner, P1);
    runner.cast(ray).target_object(sniper).resolve();
    assert_eq!(runner.state().objects[&sniper].controller, P1);
    pass_to(&mut runner, P1);
    runner.cast(unsummon).target_object(sniper).resolve();
    assert_eq!(runner.state().objects[&sniper].zone, Zone::Hand);

    pass_to(&mut runner, P0);
    fund(&mut runner, P0, ManaType::Red, 2);
    let before = runner.life(P1);
    let channel = channel_ability(&runner, sniper);
    runner
        .activate(sniper, channel)
        .target_player(P1)
        .accept_optional()
        .resolve();
    settle(&mut runner);
    assert_eq!(before - runner.life(P1), 2);
    assert_eq!(
        runner.state().objects[&quest]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("quest".to_string())),
        Some(&1)
    );
}

/// The Channel ability of a card in hand.
fn channel_ability(runner: &GameRunner, card: ObjectId) -> usize {
    runner.state().objects[&card]
        .abilities
        .iter()
        .position(|ability| ability.activation_zone == Some(Zone::Hand))
        .expect("the card has a Channel ability")
}

/// Passes priority, a whole team at a time, until `player` holds it.
fn pass_team_to(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..4 {
        if runner.state().waiting_for == (WaitingFor::Priority { player }) {
            return;
        }
        runner.pass_holding_team().expect("pass priority");
    }
    panic!("{player:?} never received priority");
}

/// P0 casts P1's Hypothesizzle from the graveyard with Memory Plunder, or P1 casts it from
/// hand. Its caster discards a Sol Ring and aims the 4 damage at `target`; returns the damage
/// marked there.
fn hypothesizzle_damage(mut scenario: GameScenario, stolen: bool, target: ObjectId) -> u32 {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let (caster, zone) = if stolen {
        (P0, Zone::Graveyard)
    } else {
        (P1, Zone::Hand)
    };
    let hypothesizzle = scenario.add_real_card(P1, "Hypothesizzle", zone, db);
    let plunder = scenario.add_real_card(P0, "Memory Plunder", Zone::Hand, db);
    let sol_ring = scenario.add_real_card(caster, "Sol Ring", Zone::Hand, db);
    let mut runner = scenario.build();
    for mana in [ManaType::Blue, ManaType::Red] {
        for _ in 0..4 {
            let unit = ManaUnit::new(mana, ObjectId(0), false, vec![]);
            let _ = runner.state_mut().add_mana_to_pool(caster, unit);
        }
    }
    if stolen {
        drop(runner.cast(plunder).target_object(hypothesizzle).commit());
    } else {
        runner
            .act(GameAction::PassPriority)
            .expect("P1 gets priority");
        drop(runner.cast(hypothesizzle).commit());
    }

    let mut targeted = 0;
    for _ in 0..40 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(*player, caster);
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::DiscardChoice { .. } => GameAction::SelectCards {
                cards: vec![sol_ring],
            },
            WaitingFor::TriggerTargetSelection { player, .. } => {
                assert_eq!(*player, caster);
                assert_eq!(runner.state().objects[&hypothesizzle].zone, Zone::Graveyard);
                targeted += 1;
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Object(target)),
                }
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("step accepted");
    }
    assert_eq!(targeted, 1);
    runner.state().objects[&target].damage_marked(Reader::Outside)
}

/// CR 603.7d + CR 603.12: the source of "when you do" is the spell, which P0 controlled when
/// it left the stack, although the card is in P1's graveyard.
#[test]
fn obosh_doubles_the_reflexive_damage_of_a_spell_you_cast_from_an_opponents_graveyard() {
    for (stolen, damage) in [(true, 8), (false, 4)] {
        let mut scenario = main_phase();
        add_obosh(&mut scenario);
        let ancients = scenario
            .add_creature(P1, "Indomitable Ancients", 2, 10)
            .id();
        assert_eq!(hypothesizzle_damage(scenario, stolen, ancients), damage);
    }
}

/// CR 603.7d + CR 702.15c: Calibrated Blast had the lifelink Judith gave it as it last existed
/// on the stack, so its "when you reveal" damage gains life.
#[test]
fn reflexive_damage_keeps_the_lifelink_granted_to_its_spell() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = main_phase();
    scenario.add_creature_from_oracle(P0, "Judith, Carnage Connoisseur", 3, 4, JUDITH);
    let blast = scenario.add_real_card(P0, "Calibrated Blast", Zone::Hand, db);
    scenario
        .add_spell_to_library_top(P0, "Shock", true)
        .with_mana_cost(cost(vec![ManaCostShard::Red], 0));
    let mut runner = scenario.build();
    fund(&mut runner, P0, ManaType::Red, 3);
    let before = (runner.life(P0), runner.life(P1));
    let card_id = runner.state().objects[&blast].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: blast,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Calibrated Blast can be cast");

    let (mut chosen, mut targeted) = (0, 0);
    for _ in 0..40 {
        let action = match &runner.state().waiting_for {
            WaitingFor::AbilityModeChoice { .. } => {
                chosen += 1;
                GameAction::SelectModes { indices: vec![0] }
            }
            WaitingFor::TriggerTargetSelection { .. } => {
                assert_eq!(runner.state().objects[&blast].zone, Zone::Graveyard);
                targeted += 1;
                GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(P1)),
                }
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("step accepted");
    }
    assert_eq!((chosen, targeted), (1, 1));
    assert_eq!(
        (runner.life(P0), runner.life(P1)),
        (before.0 + 1, before.1 - 1)
    );
}

/// CR 608.2h + CR 702.103f: the Fanatic was enchanted when it was sacrificed, although Boon
/// Satyr is a creature again when the damage is dealt.
#[test]
fn wall_of_putrid_flesh_reads_the_aura_a_sacrificed_source_had() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    for enchanted in [false, true] {
        let mut scenario = main_phase();
        let fanatic = add_mogg_fanatic(&mut scenario, P0);
        let satyr = scenario.add_real_card(P0, "Boon Satyr", Zone::Hand, db);
        let wall = scenario.add_real_card(P1, "Wall of Putrid Flesh", Zone::Battlefield, db);
        let mut runner = scenario.build();
        if enchanted {
            fund(&mut runner, P0, ManaType::Green, 5);
            runner
                .cast(satyr)
                .alternative_cast(AlternativeCastDecision::Alternative)
                .target_object(fanatic)
                .resolve();
            assert_eq!(runner.state().objects[&fanatic].attachments, [satyr]);
        }

        runner.activate(fanatic, 0).target_object(wall).resolve();
        assert_eq!(runner.state().objects[&fanatic].zone, Zone::Graveyard);
        if enchanted {
            let satyr = &runner.state().objects[&satyr];
            assert_eq!(satyr.zone, Zone::Battlefield);
            assert!(satyr.card_types.core_types.contains(&CoreType::Creature));
        }
        assert_eq!(
            runner.state().objects[&wall].damage_marked(Reader::Outside),
            u32::from(!enchanted)
        );
    }
}

/// CR 611.2a + CR 614.5: every damage event of the turn is doubled once per Overblaze, for
/// the target alone, until the turn ends.
#[test]
fn overblaze_doubles_every_damage_event_of_its_target_this_turn() {
    let mut scenario = main_phase();
    let pyromancer = add_pyromancer(&mut scenario, P0);
    let bears = add_grizzly_bears(&mut scenario);
    let first = add_overblaze(&mut scenario);
    let second = add_overblaze(&mut scenario);
    let mut runner = scenario.build();

    overblaze(&mut runner, first, pyromancer);
    assert_eq!(use_ability(&mut runner, pyromancer, 0, P1), 2);
    untap(&mut runner, pyromancer);
    assert_eq!(use_ability(&mut runner, pyromancer, 0, P1), 2);
    assert_eq!(attack(&mut runner, &[bears]), 2, "not the target");

    overblaze(&mut runner, second, pyromancer);
    untap(&mut runner, pyromancer);
    assert_eq!(use_ability(&mut runner, pyromancer, 0, P1), 4);

    to_next_turn(&mut runner);
    untap(&mut runner, pyromancer);
    assert_eq!(use_ability(&mut runner, pyromancer, 0, P1), 1);
}

/// CR 702.47a + CR 601.2c: the spliced text has its own target.
#[test]
fn spliced_overblaze_doubles_its_own_target() {
    let mut scenario = main_phase();
    let bears = add_grizzly_bears(&mut scenario);
    let spike = scenario
        .add_spell_to_hand_from_oracle(P0, "Lava Spike", false, LAVA_SPIKE)
        .with_subtypes(vec!["Arcane"])
        .with_mana_cost(cost(vec![ManaCostShard::Red], 0))
        .id();
    let spliced = add_overblaze(&mut scenario);
    let mut runner = scenario.build();

    let before = runner.life(P1);
    cast_arcane(
        &mut runner,
        spike,
        5,
        Some(spliced),
        &[TargetRef::Player(P1), TargetRef::Object(bears)],
    );
    settle(&mut runner);
    assert_eq!(before - runner.life(P1), 3);
    assert_eq!(attack(&mut runner, &[bears]), 4);
}

/// CR 608.2b: with only the spliced target illegal, the rest resolves and nothing is doubled,
/// the host spell's own target included.
#[test]
fn spliced_overblaze_with_an_illegal_target_doubles_nothing() {
    let mut scenario = main_phase();
    let giant = add_hill_giant(&mut scenario);
    let bears = add_grizzly_bears(&mut scenario);
    let ray = scenario
        .add_spell_to_hand_from_oracle(P0, "Glacial Ray", true, "")
        .with_subtypes(vec!["Arcane"])
        .from_oracle_text_with_keywords(&["Splice"], GLACIAL_RAY)
        .with_mana_cost(cost(vec![ManaCostShard::Red], 1))
        .id();
    let spliced = add_overblaze(&mut scenario);
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(cost(vec![ManaCostShard::Blue], 0))
        .id();
    let mut runner = scenario.build();

    cast_arcane(
        &mut runner,
        ray,
        6,
        Some(spliced),
        &[TargetRef::Object(giant), TargetRef::Object(bears)],
    );
    fund(&mut runner, P0, ManaType::Blue, 1);
    let resolved = runner.cast(unsummon).target_object(bears).resolve();
    assert_eq!(resolved.zone_of(bears), Zone::Hand);
    assert_eq!(resolved.zone_of(ray), Zone::Graveyard);
    assert_eq!(resolved.damage_marked(giant), 2);
    assert!(runner.state().pending_damage_replacements.is_empty());
    assert_eq!(attack(&mut runner, &[giant]), 3);
}

/// CR 113.7a + CR 608.2h: the target is still the source after it is sacrificed.
#[test]
fn overblaze_covers_damage_its_target_deals_after_leaving() {
    let mut scenario = main_phase();
    let fanatic = add_mogg_fanatic(&mut scenario, P0);
    let spell = add_overblaze(&mut scenario);
    let mut runner = scenario.build();

    overblaze(&mut runner, spell, fanatic);
    assert_eq!(use_ability(&mut runner, fanatic, 0, P1), 2);
    assert_eq!(runner.state().objects[&fanatic].zone, Zone::Graveyard);
}

/// CR 400.7: a target that leaves and returns is a new object, which Overblaze does not cover.
#[test]
fn overblaze_does_not_follow_its_target_through_a_zone_change() {
    for blink in [true, false] {
        let mut scenario = main_phase();
        let goblin = scenario
            .add_creature(P0, "Raging Goblin", 1, 1)
            .from_oracle_text_with_keywords(&["Haste"], RAGING_GOBLIN)
            .with_mana_cost(cost(vec![ManaCostShard::Red], 0))
            .id();
        let spell = add_overblaze(&mut scenario);
        let cloudshift = scenario
            .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
            .with_mana_cost(cost(vec![ManaCostShard::White], 0))
            .id();
        let mut runner = scenario.build();

        overblaze(&mut runner, spell, goblin);
        if blink {
            let before = runner.state().objects[&goblin].incarnation;
            fund(&mut runner, P0, ManaType::White, 1);
            runner.cast(cloudshift).target_object(goblin).resolve();
            let returned = &runner.state().objects[&goblin];
            assert_eq!(returned.zone, Zone::Battlefield);
            assert_ne!(returned.incarnation, before, "it left and returned");
        }
        let expected = if blink { 1 } else { 2 };
        assert_eq!(attack(&mut runner, &[goblin]), expected, "blink: {blink}");
    }
}

/// CR 609.7c: a source the parser cannot read leaves a gap, not a doubling of every source.
#[test]
fn bitter_feud_doubles_nothing_while_its_source_is_unread() {
    let parsed = parse_oracle_text(
        BITTER_FEUD,
        "Bitter Feud",
        &[],
        &["Enchantment".to_string()],
        &[],
    );
    assert!(parsed.replacements.is_empty());
    assert!(parsed.abilities.iter().any(|ability| matches!(
        &*ability.effect,
        Effect::Unimplemented { name, .. } if name == "replacement_structure"
    )));

    let mut scenario = main_phase();
    scenario.add_enchantment_from_oracle(P0, "Bitter Feud", BITTER_FEUD);
    let shock = add_shock(&mut scenario, P0);
    let mut runner = scenario.build();
    fund(&mut runner, P0, ManaType::Red, 1);
    let shocked = runner.cast(shock).target_player(P1).resolve();
    assert_eq!(shocked.life_delta(P1), -2);
}

fn add_dual_doomsuits(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_artifact_from_oracle(P0, "Dual Doomsuits", "")
        .with_subtypes(vec!["Contraption"])
        .from_oracle_text(DUAL_DOOMSUITS)
        .id()
}

/// Puts Dual Doomsuits on sprocket 1, passes priority into P0's next upkeep and answers its
/// crank prompt.
fn accept_crank(runner: &mut GameRunner, doomsuits: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&doomsuits)
        .unwrap()
        .contraption_sprocket = Some(1);

    for _ in 0..80 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::ChooseObjectsSelection {
                player, eligible, ..
            } => {
                assert_eq!(*player, P0);
                assert_eq!(*eligible, vec![TargetRef::Object(doomsuits)]);
                assert_eq!(runner.state().phase, Phase::Upkeep);
                runner
                    .act(GameAction::SelectTargets {
                        targets: vec![TargetRef::Object(doomsuits)],
                    })
                    .expect("crank the Contraption");
                return;
            }
            other => panic!("unexpected prompt before the upkeep: {other:?}"),
        };
        runner.act(action).expect("turn step accepted");
    }
    panic!("P0's upkeep never offered the crank");
}

fn crank(runner: &mut GameRunner, doomsuits: ObjectId) {
    accept_crank(runner, doomsuits);
    assert_eq!(runner.state().stack.len(), 1, "one crank, one trigger");
    settle(runner);
}

/// CR 117.5 + CR 603.3b: the crank trigger and the upkeep's own trigger are put on the stack
/// together, once each.
#[test]
fn dual_doomsuits_triggers_once_beside_another_upkeep_trigger() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = main_phase();
    let doomsuits = add_dual_doomsuits(&mut scenario);
    let confidant = scenario.add_real_card(P0, "Dark Confidant", Zone::Battlefield, db);
    let pyromancer = add_pyromancer(&mut scenario, P0);
    let mut runner = scenario.build();
    accept_crank(&mut runner, doomsuits);

    let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for else {
        panic!(
            "expected an order for two triggers, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let mut sources: Vec<_> = triggers.iter().map(|trigger| trigger.source_id).collect();
    sources.sort();
    let mut expected = vec![doomsuits, confidant];
    expected.sort();
    assert_eq!(sources, expected);

    let hand = runner.state().players[0].hand.len();
    runner
        .act(GameAction::OrderTriggers { order: vec![1, 0] })
        .expect("order the triggers");
    assert_eq!(runner.state().stack.len(), 2);
    settle(&mut runner);
    assert_eq!(runner.state().players[0].hand.len(), hand + 1);
    assert_eq!(use_ability(&mut runner, pyromancer, 0, P1), 2);
}

/// CR 611.2a: cranking Dual Doomsuits doubles damage from its controller's sources that turn.
#[test]
fn dual_doomsuits_doubles_your_sources_for_the_turn() {
    let mut scenario = main_phase();
    let doomsuits = add_dual_doomsuits(&mut scenario);
    let mine = add_pyromancer(&mut scenario, P0);
    let my_second = add_pyromancer(&mut scenario, P0);
    let theirs = add_pyromancer(&mut scenario, P1);
    let mut runner = scenario.build();
    crank(&mut runner, doomsuits);

    assert_eq!(use_ability(&mut runner, mine, 0, P1), 2);
    pass_to_opponent(&mut runner);
    assert_eq!(use_ability(&mut runner, theirs, 0, P0), 1);
    to_next_turn(&mut runner);
    assert_eq!(use_ability(&mut runner, my_second, 0, P1), 1);
}

/// CR 608.2h + CR 609.7b: P0 controlled the Pyromancer when it was exiled in response to its
/// own ability; the one back under its owner's control is a new object (CR 400.7).
#[test]
fn dual_doomsuits_doubles_a_stolen_source_that_returned_to_its_owner() {
    let mut scenario = main_phase();
    let doomsuits = add_dual_doomsuits(&mut scenario);
    let pyromancer = add_pyromancer(&mut scenario, P1);
    let ray = scenario
        .add_spell_to_hand_from_oracle(P0, "Ray of Command", true, RAY_OF_COMMAND)
        .id();
    let blink = scenario
        .add_spell_to_hand_from_oracle(P0, "Momentary Blink", true, MOMENTARY_BLINK)
        .id();
    let mut runner = scenario.build();
    crank(&mut runner, doomsuits);
    runner.cast(ray).target_object(pyromancer).resolve();
    assert_eq!(runner.state().objects[&pyromancer].controller, P0);

    let before = runner.life(P1);
    runner
        .act(GameAction::ActivateAbility {
            source_id: pyromancer,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the stolen Pyromancer can be used");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("P1 is a legal target");
    assert_eq!(runner.state().stack.len(), 1);
    drop(runner.cast(blink).target_object(pyromancer).commit());
    runner.resolve_top();
    assert_eq!(runner.state().stack.len(), 1);
    let returned = &runner.state().objects[&pyromancer];
    assert_eq!(
        (returned.zone, returned.controller),
        (Zone::Battlefield, P1)
    );

    settle(&mut runner);
    assert_eq!(before - runner.life(P1), 2);
}

/// CR 108.4a: a card dealing damage from a graveyard is its owner's, also after P0
/// controlled the permanent it was.
#[test]
fn dual_doomsuits_reads_the_owner_of_a_source_in_a_graveyard() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    for (owner, opponent, damage) in [(P0, P1, 6), (P1, P0, 3)] {
        let mut scenario = main_phase();
        let doomsuits = add_dual_doomsuits(&mut scenario);
        let soul = scenario.add_real_card(owner, "Soul of Shandalar", Zone::Battlefield, db);
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let feeder = scenario
            .add_creature_from_oracle(P0, "Carrion Feeder", 1, 1, CARRION_FEEDER)
            .id();
        let ray = scenario
            .add_spell_to_hand_from_oracle(P0, "Ray of Command", true, RAY_OF_COMMAND)
            .id();
        let mut runner = scenario.build();
        crank(&mut runner, doomsuits);
        if owner == P1 {
            runner.cast(ray).target_object(soul).resolve();
        }
        assert_eq!(runner.state().objects[&soul].controller, P0);
        runner.activate(feeder, 0).pay_with(&[soul]).resolve();
        assert_eq!(runner.state().objects[&soul].zone, Zone::Graveyard);

        pass_to(&mut runner, owner);
        fund(&mut runner, owner, ManaType::Red, 5);
        let before = runner.life(opponent);
        let creature = if opponent == P0 { feeder } else { bears };
        runner
            .activate(soul, 1)
            .target_player(opponent)
            .target_object(creature)
            .resolve();
        settle(&mut runner);
        assert_eq!(before - runner.life(opponent), damage);
        assert_eq!(runner.state().objects[&creature].zone, Zone::Graveyard);
        assert_eq!(runner.state().objects[&soul].zone, Zone::Exile);
    }
}
