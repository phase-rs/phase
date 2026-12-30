//! Damage doubling that names its source: "a source you control with an odd mana value"
//! (Obosh, the Preypiercer), "each time target permanent would deal damage" (Overblaze) and
//! "each time a source you control would deal damage this turn" (Dual Doomsuits). Bitter
//! Feud's source is not supported; its line must stay a gap and double nothing.

use engine::game::combat::AttackTarget;
use engine::game::contraptions::perform_contraption_upkeep_turn_based_action;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::parse_oracle_text;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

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
const SHOCK: &str = "Shock deals 2 damage to any target.";
const BLAZE: &str = "Blaze deals X damage to any target.";
const LAVA_SPIKE: &str = "Lava Spike deals 3 damage to target player or planeswalker.";
const GLACIAL_RAY: &str = "Glacial Ray deals 2 damage to any target.\nSplice onto Arcane {1}{R} (As you cast an Arcane spell, you may reveal this card from your hand and pay its splice cost. If you do, add this card's effects to that spell.)";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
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
/// order.
fn settle(runner: &mut GameRunner) {
    for _ in 0..40 {
        let action = match &runner.state().waiting_for {
            WaitingFor::ReplacementChoice { .. } => GameAction::ChooseReplacement { index: 0 },
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                GameAction::PassPriority
            }
            _ => return,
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

/// Puts Dual Doomsuits on sprocket 1 and cranks it in P0's upkeep.
fn crank(runner: &mut GameRunner, doomsuits: ObjectId) {
    runner
        .state_mut()
        .objects
        .get_mut(&doomsuits)
        .unwrap()
        .contraption_sprocket = Some(1);

    let mut events = Vec::new();
    let prompt = perform_contraption_upkeep_turn_based_action(runner.state_mut(), &mut events);
    assert!(matches!(
        prompt,
        Some(WaitingFor::ChooseObjectsSelection { .. })
    ));
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(doomsuits)],
        })
        .expect("crank the Contraption");
    assert_eq!(runner.state().stack.len(), 1, "one crank, one trigger");
    settle(runner);
}

/// CR 611.2a: cranking Dual Doomsuits doubles damage from its controller's sources that turn.
#[test]
fn dual_doomsuits_doubles_your_sources_for_the_turn() {
    let mut scenario = main_phase();
    scenario.at_phase(Phase::Upkeep);
    let doomsuits = scenario
        .add_artifact_from_oracle(P0, "Dual Doomsuits", "")
        .with_subtypes(vec!["Contraption"])
        .from_oracle_text(DUAL_DOOMSUITS)
        .id();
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

/// CR 608.2h + CR 609.7b: Dual Doomsuits also covers a stolen creature sacrificed for its
/// own ability.
#[test]
fn dual_doomsuits_doubles_a_stolen_and_sacrificed_source() {
    let mut scenario = main_phase();
    scenario.at_phase(Phase::Upkeep);
    let doomsuits = scenario
        .add_artifact_from_oracle(P0, "Dual Doomsuits", "")
        .with_subtypes(vec!["Contraption"])
        .from_oracle_text(DUAL_DOOMSUITS)
        .id();
    let theirs = add_mogg_fanatic(&mut scenario, P1);
    let ray = scenario
        .add_spell_to_hand_from_oracle(P0, "Ray of Command", true, RAY_OF_COMMAND)
        .id();
    let mut runner = scenario.build();
    crank(&mut runner, doomsuits);

    runner.cast(ray).target_object(theirs).resolve();
    assert_eq!(runner.state().objects[&theirs].controller, P0);
    assert_eq!(use_ability(&mut runner, theirs, 0, P1), 2);
    assert_eq!(runner.state().objects[&theirs].zone, Zone::Graveyard);
}
