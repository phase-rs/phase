//! CR 603.2d: an entering-permanent trigger doubler doubles only what its
//! printed entrant causes.
//!
//! Traveling Chocobo: "If a land or Bird you control entering the battlefield
//! causes a triggered ability of a permanent you control to trigger, that
//! ability triggers an additional time." Ruling (2025-06-06): "If a land or
//! Bird you control entering at the same time as Traveling Chocobo (including
//! Traveling Chocobo itself) causes a triggered ability of a permanent you
//! control to trigger, that ability triggers an additional time."
//!
//! Naban, Dean of Iteration: "If a Wizard you control entering causes a
//! triggered ability of a permanent you control to trigger, that ability
//! triggers an additional time."
//!
//! The entrant is qualified on two axes the cause must carry: its type (a
//! subtype — Bird, Wizard — disjunctive with any core type: "a land or Bird")
//! and its controller ("you control", CR 109.4). Red at base: the cause kept
//! only core types, so a Bird or a Wizard entering was not a cause (Chocobo) or
//! every permanent was (Naban), and an opponent's land doubled Chocobo's
//! controller's triggers.
//!
//! Signals: Soul Warden's life gain counts its resolved instances; Ankh of
//! Mishra's damage counts its resolved instances.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::triggers::drain_order_triggers_with_identity;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const TRAVELING_CHOCOBO: &str = "You may look at the top card of your library any time.\nYou may play lands and cast Bird spells from the top of your library.\nIf a land or Bird you control entering the battlefield causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.";
const NABAN: &str = "If a Wizard you control entering causes a triggered ability of a permanent you control to trigger, that ability triggers an additional time.";
const SOUL_WARDEN: &str = "Whenever another creature enters, you gain 1 life.";
const ANKH_OF_MISHRA: &str =
    "Whenever a land enters, this artifact deals 2 damage to that land's controller.";
const STORM_CROW: &str =
    "Flying (This creature can't be blocked except by creatures with flying or reach.)";
const PRODIGAL_SORCERER: &str = "{T}: This creature deals 1 damage to any target.";
const REANIMATE: &str = "Put target creature card from a graveyard onto the battlefield under your control. You lose life equal to that card's mana value.";
const CHANGELING_OUTCAST: &str =
    "Changeling (This card is every creature type.)\nThis creature can't block and can't be blocked.";
const SATORU: &str = "Menace\nWhenever Satoru and/or one or more other nontoken creatures you control enter, if none of them were cast or no mana was spent to cast them, draw a card.";
const EVER_AFTER: &str = "Return up to two target creature cards from your graveyard to the battlefield. Each of those creatures is a black Zombie in addition to its other colors and types. Put Ever After on the bottom of its owner's library.";

/// Three players: the doubler's controller (P0) and two opponents.
fn three_player_main() -> GameScenario {
    let mut s = GameScenario::new_n_player(3, 603);
    s.at_phase(Phase::PreCombatMain);
    s
}

fn add_chocobo(s: &mut GameScenario) -> ObjectId {
    s.add_creature_from_oracle(P0, "Traveling Chocobo", 3, 2, TRAVELING_CHOCOBO)
        .with_subtypes(vec!["Bird"])
        .id()
}

fn add_naban(s: &mut GameScenario) -> ObjectId {
    s.add_creature_from_oracle(P0, "Naban, Dean of Iteration", 2, 1, NABAN)
        .with_subtypes(vec!["Human", "Wizard"])
        .as_legendary()
        .id()
}

fn add_soul_warden(s: &mut GameScenario) -> ObjectId {
    s.add_creature_from_oracle(P0, "Soul Warden", 1, 1, SOUL_WARDEN)
        .with_subtypes(vec!["Human", "Cleric"])
        .id()
}

fn add_ankh(s: &mut GameScenario) -> ObjectId {
    s.add_artifact_from_oracle(P0, "Ankh of Mishra", ANKH_OF_MISHRA)
        .id()
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner.state().players[player.0 as usize].life
}

/// Hand `player` the turn's main-phase priority, so it may play a land or
/// cast a creature spell.
fn give_main_phase_to(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
}

/// Pass priority, ordering simultaneous triggers, until priority returns with
/// an empty stack. Any other prompt fails the test.
fn settle(runner: &mut GameRunner) {
    for _ in 0..128 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner
                    .act(GameAction::PassPriority)
                    .expect("priority pass accepted");
            }
            WaitingFor::OrderTriggers { .. } => {
                drain_order_triggers_with_identity(runner.state_mut());
            }
            other => panic!("unexpected prompt while resolving: {other:?}"),
        }
    }
    panic!("stack did not settle");
}

fn cast_and_settle(runner: &mut GameRunner, spell: ObjectId) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast accepted");
    settle(runner);
}

fn play_land_and_settle(runner: &mut GameRunner, land: ObjectId) {
    let card_id = runner.state().objects[&land].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: land,
            card_id,
        })
        .expect("land play accepted");
    settle(runner);
}

/// CR 603.2d: a Bird its controller casts doubles Soul Warden; Grizzly Bears,
/// neither land nor Bird, does not. Revert-to-red: with the cause carrying
/// core types only, the Bird gains 1 life, not 2.
#[test]
fn chocobo_doubles_a_bird_you_control_entering_but_not_another_creature() {
    let mut s = three_player_main();
    add_chocobo(&mut s);
    add_soul_warden(&mut s);
    let crow = s
        .add_creature_to_hand_from_oracle(P0, "Storm Crow", 1, 2, STORM_CROW)
        .with_subtypes(vec!["Bird"])
        .id();
    let bears = s
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let mut runner = s.build();

    let start = life(&runner, P0);
    cast_and_settle(&mut runner, crow);
    assert_eq!(
        life(&runner, P0),
        start + 2,
        "a Bird you control: 2 triggers"
    );

    cast_and_settle(&mut runner, bears);
    assert_eq!(life(&runner, P0), start + 3, "a Bear: 1 trigger");
}

/// The 2025-06-06 ruling: Traveling Chocobo entering is itself a Bird you
/// control entering. Revert-to-red: 1 life, not 2.
#[test]
fn chocobo_doubles_triggers_its_own_entering_causes() {
    let mut s = three_player_main();
    add_soul_warden(&mut s);
    let chocobo = s
        .add_creature_to_hand_from_oracle(P0, "Traveling Chocobo", 3, 2, TRAVELING_CHOCOBO)
        .with_subtypes(vec!["Bird"])
        .id();
    let mut runner = s.build();

    let start = life(&runner, P0);
    cast_and_settle(&mut runner, chocobo);
    assert_eq!(life(&runner, P0), start + 2);
}

/// CR 603.2d: a land its controller plays doubles Ankh of Mishra, which deals
/// 2 damage to that land's controller per resolved instance. Reach guard for
/// the opponent case below: the land axis still doubles.
#[test]
fn chocobo_doubles_a_land_you_control_entering() {
    let mut s = three_player_main();
    add_chocobo(&mut s);
    add_ankh(&mut s);
    let forest = s.add_land_to_hand(P0, "Forest").id();
    let mut runner = s.build();

    let start = life(&runner, P0);
    play_land_and_settle(&mut runner, forest);
    assert_eq!(life(&runner, P0), start - 4, "your land: 2 triggers");
}

/// CR 109.4 + CR 603.2d: a land an opponent controls entering is not "a land
/// you control entering", so Ankh of Mishra triggers once when P1 plays a land
/// on P1's turn. Revert-to-red: P1 is dealt 4, not 2.
#[test]
fn chocobo_does_not_double_a_land_an_opponent_controls_entering() {
    let mut s = three_player_main();
    add_chocobo(&mut s);
    add_ankh(&mut s);
    let forest = s.add_land_to_hand(P1, "Forest").id();
    let mut runner = s.build();
    give_main_phase_to(&mut runner, P1);

    let (p0_start, p1_start) = (life(&runner, P0), life(&runner, P1));
    play_land_and_settle(&mut runner, forest);
    assert_eq!(
        life(&runner, P1),
        p1_start - 2,
        "an opponent's land: 1 trigger"
    );
    assert_eq!(life(&runner, P0), p0_start, "P0 is dealt no damage");
}

/// CR 603.2d + CR 109.4: Naban doubles Soul Warden for a Wizard its controller
/// casts, not for P0's Grizzly Bears or an opponent's Wizard. Revert-to-red:
/// the cause carried no entrant qualifier at all, so the Bears and the
/// opponent's Wizard each gained 2 life.
#[test]
fn naban_doubles_only_a_wizard_you_control_entering() {
    let mut s = three_player_main();
    add_naban(&mut s);
    add_soul_warden(&mut s);
    let sorcerer = s
        .add_creature_to_hand_from_oracle(P0, "Prodigal Sorcerer", 1, 1, PRODIGAL_SORCERER)
        .with_subtypes(vec!["Human", "Wizard", "Sorcerer"])
        .id();
    let bears = s
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let opponent_sorcerer = s
        .add_creature_to_hand_from_oracle(P1, "Prodigal Sorcerer", 1, 1, PRODIGAL_SORCERER)
        .with_subtypes(vec!["Human", "Wizard", "Sorcerer"])
        .id();
    let mut runner = s.build();

    let start = life(&runner, P0);
    cast_and_settle(&mut runner, sorcerer);
    assert_eq!(
        life(&runner, P0),
        start + 2,
        "a Wizard you control: 2 triggers"
    );

    cast_and_settle(&mut runner, bears);
    assert_eq!(life(&runner, P0), start + 3, "a Bear: 1 trigger");

    give_main_phase_to(&mut runner, P1);
    cast_and_settle(&mut runner, opponent_sorcerer);
    assert_eq!(
        life(&runner, P0),
        start + 4,
        "an opponent's Wizard: 1 trigger"
    );
}

/// CR 109.4 + CR 110.2a: "a Bird you control" names the entrant's controller,
/// not its owner. Reanimate puts P1's Storm Crow onto the battlefield under
/// P0's control, so Chocobo doubles Soul Warden: P0 loses 2 (Storm Crow's mana
/// value) and gains 2. Reading the entrant's owner (P1) gains only 1.
#[test]
fn chocobo_doubles_an_opponents_bird_entering_under_your_control() {
    let mut s = three_player_main();
    add_chocobo(&mut s);
    add_soul_warden(&mut s);
    let crow = s
        .add_creature_to_graveyard(P1, "Storm Crow", 1, 2)
        .with_subtypes(vec!["Bird"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 1,
        })
        .id();
    let reanimate = s
        .add_spell_to_hand_from_oracle(P0, "Reanimate", false, REANIMATE)
        .with_mana_cost(ManaCost::zero())
        .id();
    let mut runner = s.build();

    let start = life(&runner, P0);
    runner.cast(reanimate).target_object(crow).commit();
    settle(&mut runner);
    assert_eq!(runner.state().objects[&crow].controller, P0);
    assert_eq!(runner.state().objects[&crow].owner, P1);
    assert_eq!(
        life(&runner, P0),
        start - 2 + 2,
        "an opponent's Bird entering under your control: 2 triggers"
    );
}

/// CR 702.73a + CR 205.3m: a Changeling is every creature type, so a
/// Changeling Outcast entering under its controller is "a Wizard you control
/// entering" for Naban, and Soul Warden triggers twice.
#[test]
fn naban_doubles_a_changeling_you_control_entering() {
    let mut s = three_player_main();
    add_naban(&mut s);
    add_soul_warden(&mut s);
    let outcast = s
        .add_creature_to_hand(P0, "Changeling Outcast", 1, 1)
        .from_oracle_text_with_keywords(&["Changeling"], CHANGELING_OUTCAST)
        .with_subtypes(vec!["Shapeshifter"])
        .id();
    let mut runner = s.build();
    runner.state_mut().all_creature_types = ["Cleric", "Human", "Shapeshifter", "Wizard"]
        .map(String::from)
        .to_vec();

    let start = life(&runner, P0);
    cast_and_settle(&mut runner, outcast);
    assert_eq!(
        life(&runner, P0),
        start + 2,
        "a Changeling you control: 2 triggers"
    );
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[player.0 as usize].hand.len()
}

/// Naban and Satoru on P0's battlefield; Ever After returns `returned`, named
/// as (name, creature subtypes) and targeted in that order, from P0's
/// graveyard. Returns the cards P0 drew.
fn ever_after_under_naban_and_satoru(returned: [(&str, &[&str]); 2]) -> usize {
    let mut s = three_player_main();
    add_naban(&mut s);
    s.add_creature_from_oracle(P0, "Satoru, the Infiltrator", 2, 3, SATORU)
        .with_subtypes(vec!["Human", "Ninja", "Rogue"])
        .as_legendary();
    let targets = returned.map(|(name, subtypes)| {
        s.add_creature_to_graveyard(P0, name, 1, 1)
            .with_subtypes(subtypes.to_vec())
            .id()
    });
    let ever_after = s
        .add_spell_to_hand_from_oracle(P0, "Ever After", false, EVER_AFTER)
        .with_mana_cost(ManaCost::zero())
        .id();
    for name in ["Draw 1", "Draw 2", "Draw 3"] {
        s.add_card_to_library_top(P0, name);
    }
    let mut runner = s.build();

    let hand_after_cast = hand_size(&runner, P0) - 1;
    runner.cast(ever_after).target_objects(&targets).commit();
    settle(&mut runner);
    for target in targets {
        assert_eq!(
            runner.state().objects[&target].zone,
            engine::types::zones::Zone::Battlefield
        );
    }
    hand_size(&runner, P0) - hand_after_cast
}

/// CR 603.2c + CR 603.2d: Satoru triggers once for a Grizzly Bears and a
/// Prodigal Sorcerer entering together. The Wizard is one of the entrants that
/// caused it, so Naban makes it trigger an additional time, whichever order the
/// two were chosen in. Revert-to-red: with the Bears first, the doubler read
/// only the firing's first entry and P0 drew 1.
#[test]
fn naban_doubles_a_trigger_a_wizard_caused_together_with_another_creature() {
    const BEAR: (&str, &[&str]) = ("Grizzly Bears", &["Bear"]);
    const WIZARD: (&str, &[&str]) = ("Prodigal Sorcerer", &["Human", "Wizard", "Sorcerer"]);
    assert_eq!(
        ever_after_under_naban_and_satoru([BEAR, WIZARD]),
        2,
        "Bears first: 2 triggers"
    );
    assert_eq!(
        ever_after_under_naban_and_satoru([WIZARD, BEAR]),
        2,
        "Wizard first: 2 triggers"
    );
    assert_eq!(
        ever_after_under_naban_and_satoru([BEAR, ("Runeclaw Bear", &["Bear"])]),
        1,
        "no Wizard: 1 trigger"
    );
}
