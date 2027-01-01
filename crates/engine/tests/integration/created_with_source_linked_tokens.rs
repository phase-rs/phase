//! CR 607.2c: "tokens created with this creature / enchantment / it" names only the tokens an
//! object's own linked ability put onto the battlefield.
//!
//! The class cards (Faerie Artisans, Tombstone Stairwell, Arcane Artisan, Dual Nature, Tetravus)
//! are built from their verbatim Oracle text, so those rows run the parser too. The mutate rows
//! for Arcane Artisan and Dual Nature use the card fixture's parsed records instead. Every
//! survival assertion is paired, in the same test, with an earlier linked token that did leave.

use engine::database::card_db::CardDatabase;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::merge::MergeSide;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{CharacteristicSetRef, TargetRef};
use engine::types::actions::{AlternativeCastDecision, GameAction, ResolveAllScope};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastingVariant, GameState, WaitingFor};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::resolved_commands::ResolvedRulesCommand;
use engine::types::zones::Zone;

use crate::support::{restore, save, shared_card_db, try_apply_resolved_command};

/// Faerie Artisans `{3}{U}` Creature — Faerie Artificer 2/2 — verbatim Oracle text.
const FAERIE_ARTISANS: &str = "Flying\nWhenever a nontoken creature an opponent controls enters, create a token that's a copy of that creature except it's an artifact in addition to its other types. Then exile all other tokens created with this creature.";

/// Tombstone Stairwell `{2}{B}{B}` World Enchantment — verbatim Oracle text.
const TOMBSTONE_STAIRWELL: &str = "Cumulative upkeep {1}{B} (At the beginning of your upkeep, put an age counter on this permanent, then sacrifice it unless you pay its upkeep cost for each age counter on it.)\nAt the beginning of each upkeep, if this enchantment is on the battlefield, each player creates a 2/2 black Zombie creature token with haste named Tombspawn for each creature card in their graveyard.\nAt the beginning of each end step and when this enchantment leaves the battlefield, destroy all tokens created with this enchantment. They can't be regenerated.";

/// Arcane Artisan `{2}{U}` Creature — Human Wizard 0/3 — verbatim Oracle text.
const ARCANE_ARTISAN: &str = "{2}{U}, {T}: Target player draws a card, then exiles a card from their hand. If a creature card is exiled this way, that player creates a token that's a copy of that card.\nWhen this creature leaves the battlefield, exile all tokens created with it at the beginning of the next end step.";

/// Dual Nature `{4}{G}{G}` Enchantment — verbatim Oracle text.
const DUAL_NATURE: &str = "Whenever a nontoken creature enters, its controller creates a token that's a copy of that creature.\nWhenever a nontoken creature leaves the battlefield, exile all tokens with the same name as that creature.\nWhen this enchantment leaves the battlefield, exile all tokens created with this enchantment.";

/// Tetravus `{6}` Artifact Creature — Construct 1/1 — verbatim Oracle text.
const TETRAVUS: &str = "Flying\nThis creature enters with three +1/+1 counters on it.\nAt the beginning of your upkeep, you may remove any number of +1/+1 counters from this creature. If you do, create that many 1/1 colorless Tetravite artifact creature tokens. They each have flying and \"This token can't be enchanted.\"\nAt the beginning of your upkeep, you may exile any number of tokens created with this creature. If you do, put that many +1/+1 counters on this creature.";

const BEARS: &str = "Grizzly Bears";
const GIANT: &str = "Hill Giant";
const PIKER: &str = "Goblin Piker";
const SOLDIER: &str = "Soldier";

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed card fixture")
}

/// A game in P0's precombat main phase whose libraries outlast every turn a row takes.
fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Plains"; 12]);
    }
    scenario
}

fn add_faerie_artisans(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature(player, "Faerie Artisans", 2, 2)
        .from_oracle_text_with_keywords(&["Flying"], FAERIE_ARTISANS)
        .id()
}

/// A vanilla creature card in `player`'s hand that costs nothing to cast.
fn creature_card(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    power: i32,
    toughness: i32,
) -> ObjectId {
    scenario
        .add_creature_to_hand(player, name, power, toughness)
        .with_mana_cost(ManaCost::zero())
        .id()
}

/// P1's Grizzly Bears, Hill Giant and Goblin Piker, the nontoken creatures the rows cast in order.
fn p1_creatures(scenario: &mut GameScenario) -> [ObjectId; 3] {
    [
        creature_card(scenario, P1, BEARS, 2, 2),
        creature_card(scenario, P1, GIANT, 3, 3),
        creature_card(scenario, P1, PIKER, 2, 1),
    ]
}

/// Makes `player` the active player, holding priority in their precombat main phase.
fn give_turn(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.priority_passes.clear();
    state.waiting_for = WaitingFor::Priority { player };
}

/// Gives `player` five mana of each color, enough for any cost in this file.
fn fund(runner: &mut GameRunner, player: PlayerId) {
    for color in [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
    ] {
        for _ in 0..5 {
            let _ = runner
                .state_mut()
                .add_mana_to_pool(player, ManaUnit::new(color, ObjectId(0), false, vec![]));
        }
    }
}

/// Passes priority until `player` holds it.
fn give_priority(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..2 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { player: holder } if holder == player)
        {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    panic!(
        "{player:?} never got priority: {:?}",
        runner.state().waiting_for
    );
}

/// `player` casts `spell` and everything on the stack resolves.
fn cast(runner: &mut GameRunner, player: PlayerId, spell: ObjectId, target: Option<ObjectId>) {
    commit(runner, player, spell, target);
    settle(runner);
}

/// `player` casts `spell` and it stays on the stack.
fn commit(runner: &mut GameRunner, player: PlayerId, spell: ObjectId, target: Option<ObjectId>) {
    give_priority(runner, player);
    fund(runner, player);
    let mut spell = runner.cast(spell);
    if let Some(target) = target {
        spell = spell.target_object(target);
    }
    spell.commit();
}

fn settle(runner: &mut GameRunner) {
    runner.advance_until_stack_empty();
    assert!(
        runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the stack settles: {:?}",
        runner.state().waiting_for
    );
}

/// Plays on through real turns until `reached`, attacking and blocking with nothing and declining
/// every optional instruction.
fn play_until(runner: &mut GameRunner, reached: impl Fn(&GameState) -> bool) {
    for _ in 0..200 {
        if reached(runner.state()) {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: false }
            }
            other => panic!("unexpected prompt while playing on: {other:?}"),
        };
        runner.act(action).expect("play on");
    }
    panic!(
        "the awaited point never came: {:?}",
        runner.state().waiting_for
    );
}

/// Whether `player` is active with priority and an empty stack in `phase`.
fn at(state: &GameState, player: PlayerId, phase: Phase) -> bool {
    state.active_player == player
        && state.phase == phase
        && state.stack.is_empty()
        && matches!(state.waiting_for, WaitingFor::Priority { .. })
}

/// The tokens named `name` that `player` controls on the battlefield, oldest first.
fn tokens(runner: &GameRunner, player: PlayerId, name: &str) -> Vec<ObjectId> {
    let state = runner.state();
    let mut found: Vec<ObjectId> = state
        .battlefield
        .iter()
        .copied()
        .filter(|id| {
            let object = &state.objects[id];
            object.is_token && object.controller == player && object.name == name
        })
        .collect();
    found.sort();
    found
}

fn only_token(runner: &GameRunner, player: PlayerId, name: &str) -> ObjectId {
    let found = tokens(runner, player, name);
    assert_eq!(found.len(), 1, "one {name} token for {player:?}: {found:?}");
    found[0]
}

fn on_battlefield(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().battlefield.contains(&id)
}

/// Raise the Alarm's two Soldiers: tokens no class card made.
fn cast_bystanders(runner: &mut GameRunner, raise_the_alarm: ObjectId) -> Vec<ObjectId> {
    cast(runner, P0, raise_the_alarm, None);
    let soldiers = tokens(runner, P0, SOLDIER);
    assert_eq!(soldiers.len(), 2, "Raise the Alarm makes two Soldiers");
    soldiers
}

fn assert_all_on_battlefield(runner: &GameRunner, ids: &[ObjectId], what: &str) {
    for &id in ids {
        assert!(on_battlefield(runner, id), "{what} {id:?} stays");
    }
}

/// CR 607.2c + CR 608.2c: "create a token ... Then exile all other tokens created with this
/// creature" exiles the token of the previous trigger, not the one just made nor another card's.
#[test]
fn faerie_artisans_exiles_only_its_own_earlier_tokens() {
    let mut scenario = scenario();
    add_faerie_artisans(&mut scenario, P0);
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    let [bears, giant, _] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    let soldiers = cast_bystanders(&mut runner, alarm);
    give_turn(&mut runner, P1);

    cast(&mut runner, P1, bears, None);
    let first = only_token(&runner, P0, BEARS);
    assert_all_on_battlefield(&runner, &soldiers, "bystander");

    commit(&mut runner, P1, giant, None);
    let mut events = Vec::new();
    while !runner.state().stack.is_empty() {
        events.extend(runner.act(GameAction::PassPriority).expect("pass").events);
    }
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Battlefield),
                to: Zone::Exile,
                ..
            } if *object_id == first
        )),
        "the first token is exiled"
    );
    assert!(!on_battlefield(&runner, first));
    let second = only_token(&runner, P0, GIANT);
    let types = &runner.state().objects[&second].card_types.core_types;
    assert!(
        types.contains(&CoreType::Artifact) && types.contains(&CoreType::Creature),
        "an artifact in addition to its other types: {types:?}"
    );
    assert_all_on_battlefield(&runner, &soldiers, "bystander");
}

/// Ruling: "If you control multiple Faerie Artisans, each one's ability only exiles tokens created
/// with the ability of that specific Faerie Artisans."
#[test]
fn two_faerie_artisans_keep_separate_tokens() {
    let mut scenario = scenario();
    add_faerie_artisans(&mut scenario, P0);
    add_faerie_artisans(&mut scenario, P0);
    let [bears, giant, _] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    cast(&mut runner, P1, bears, None);
    assert_eq!(tokens(&runner, P0, BEARS).len(), 2, "one token each");
    cast(&mut runner, P1, giant, None);
    assert_eq!(tokens(&runner, P0, BEARS).len(), 0, "each exiles its own");
    assert_eq!(
        tokens(&runner, P0, GIANT).len(),
        2,
        "neither exiles the other's"
    );
}

/// CR 400.7 + CR 607.2c: the Artisans that returns is a new object, so the tokens the earlier one
/// made were not created with it.
#[test]
fn blinked_faerie_artisans_is_a_new_object() {
    let mut scenario = scenario();
    let artisans = add_faerie_artisans(&mut scenario, P0);
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db());
    let [bears, giant, piker] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    cast(&mut runner, P1, bears, None);
    let old = only_token(&runner, P0, BEARS);
    let incarnation = runner.state().objects[&artisans].incarnation;
    cast(&mut runner, P0, cloudshift, Some(artisans));
    assert_ne!(
        runner.state().objects[&artisans].incarnation,
        incarnation,
        "reach: the Artisans is a new object"
    );

    give_turn(&mut runner, P1);
    cast(&mut runner, P1, giant, None);
    let new = only_token(&runner, P0, GIANT);
    assert!(on_battlefield(&runner, old), "the old object's token stays");

    cast(&mut runner, P1, piker, None);
    assert!(
        !on_battlefield(&runner, new),
        "the new object's token leaves"
    );
    assert!(on_battlefield(&runner, old), "the old object's token stays");
    only_token(&runner, P0, PIKER);
}

/// CR 113.7a + CR 400.7: the ability on the stack is the old object's, so its token was created
/// with that object even though the Artisans has already returned as a new one.
#[test]
fn a_token_made_after_a_blink_belongs_to_the_object_that_triggered() {
    let mut scenario = scenario();
    let artisans = add_faerie_artisans(&mut scenario, P0);
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db());
    let [bears, giant, piker] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    commit(&mut runner, P1, bears, None);
    runner.pass_both_players();
    assert!(on_battlefield(&runner, bears));
    assert_eq!(runner.state().stack.len(), 1, "the trigger waits");
    let incarnation = runner.state().objects[&artisans].incarnation;
    commit(&mut runner, P0, cloudshift, Some(artisans));
    runner.pass_both_players();
    assert_ne!(runner.state().objects[&artisans].incarnation, incarnation);
    assert_eq!(runner.state().stack.len(), 1, "the trigger still waits");
    settle(&mut runner);
    let old = only_token(&runner, P0, BEARS);

    give_turn(&mut runner, P1);
    cast(&mut runner, P1, giant, None);
    let new = only_token(&runner, P0, GIANT);
    assert!(
        on_battlefield(&runner, old),
        "not created with the new object"
    );
    cast(&mut runner, P1, piker, None);
    assert!(
        !on_battlefield(&runner, new),
        "the new object's token leaves"
    );
    assert!(on_battlefield(&runner, old));
}

/// CR 614.1a + CR 608.2c: both tokens Doubling Season makes are the tokens this resolution created,
/// so "other" spares the pair, and the next trigger exiles the pair.
#[test]
fn doubling_season_pair_is_the_other_exemption() {
    let mut scenario = scenario();
    add_faerie_artisans(&mut scenario, P0);
    scenario.add_real_card(P0, "Doubling Season", Zone::Battlefield, db());
    let [bears, giant, _] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    cast(&mut runner, P1, bears, None);
    assert_eq!(tokens(&runner, P0, BEARS).len(), 2, "the pair stays");
    cast(&mut runner, P1, giant, None);
    assert_eq!(tokens(&runner, P0, BEARS).len(), 0, "the first pair leaves");
    assert_eq!(tokens(&runner, P0, GIANT).len(), 2, "the second pair stays");
}

/// CR 614.1a + CR 614.6 + CR 607.2c, Chatterfang ruling: "Anything else specified in the effect
/// creating the token ... applies to both the original tokens and the Squirrels."
#[test]
fn chatterfang_squirrels_are_created_with_faerie_artisans() {
    let mut scenario = scenario();
    add_faerie_artisans(&mut scenario, P0);
    scenario.add_real_card(P0, "Chatterfang, Squirrel General", Zone::Battlefield, db());
    let [bears, giant, _] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    cast(&mut runner, P1, bears, None);
    only_token(&runner, P0, BEARS);
    let first = only_token(&runner, P0, "Squirrel");
    cast(&mut runner, P1, giant, None);
    assert!(!on_battlefield(&runner, first), "the first Squirrel leaves");
    assert_ne!(only_token(&runner, P0, "Squirrel"), first);
    only_token(&runner, P0, GIANT);
    assert_eq!(tokens(&runner, P0, BEARS), vec![]);
}

/// CR 614.6 + CR 607.2c: Divine Visitation's Angels are created instead of the copies, so they are
/// the tokens created with Faerie Artisans.
#[test]
fn divine_visitation_angels_are_created_with_faerie_artisans() {
    let mut scenario = scenario();
    add_faerie_artisans(&mut scenario, P0);
    scenario.add_real_card(P0, "Divine Visitation", Zone::Battlefield, db());
    let [bears, giant, _] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    cast(&mut runner, P1, bears, None);
    let first = only_token(&runner, P0, "Angel");
    cast(&mut runner, P1, giant, None);
    assert!(!on_battlefield(&runner, first), "the first Angel leaves");
    assert_ne!(only_token(&runner, P0, "Angel"), first);
}

/// CR 607.2c + CR 607.1: a copy of the token was made by Cackling Counterpart, and the Elf by an
/// ability the Artisans was given, so neither was created with the Artisans' own ability.
#[test]
fn later_copy_and_granted_ability_tokens_are_not_linked() {
    let mut scenario = scenario();
    let artisans = add_faerie_artisans(&mut scenario, P0);
    let gond = scenario.add_real_card(P0, "Presence of Gond", Zone::Hand, db());
    let counterpart = scenario.add_real_card(P0, "Cackling Counterpart", Zone::Hand, db());
    let [bears, giant, _] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();

    cast(&mut runner, P0, gond, Some(artisans));
    let ability = runner.state().objects[&artisans]
        .abilities
        .iter()
        .position(|ability| ability.cost.is_some())
        .expect("Presence of Gond grants its ability");
    runner.activate(artisans, ability).resolve();
    settle(&mut runner);
    let elf = only_token(&runner, P0, "Elf Warrior");

    give_turn(&mut runner, P1);
    cast(&mut runner, P1, bears, None);
    let first = only_token(&runner, P0, BEARS);
    cast(&mut runner, P0, counterpart, Some(first));
    let copy = *tokens(&runner, P0, BEARS)
        .iter()
        .find(|&&id| id != first)
        .expect("Cackling Counterpart copies the token");

    give_turn(&mut runner, P1);
    cast(&mut runner, P1, giant, None);
    assert!(
        !on_battlefield(&runner, first),
        "reach: the linked token leaves"
    );
    assert!(on_battlefield(&runner, copy), "the later copy stays");
    assert!(on_battlefield(&runner, elf), "the granted ability's token");
    only_token(&runner, P0, GIANT);
}

/// CR 707.2 + CR 607.2c: a token copy of Faerie Artisans has its own pair of abilities, and is
/// itself a token created with the Artisans that made it.
#[test]
fn token_copy_of_faerie_artisans_links_its_own_tokens() {
    let mut scenario = scenario();
    add_faerie_artisans(&mut scenario, P0);
    let theirs = scenario
        .add_creature_to_hand(P1, "Faerie Artisans", 2, 2)
        .from_oracle_text_with_keywords(&["Flying"], FAERIE_ARTISANS)
        .with_mana_cost(ManaCost::zero())
        .id();
    let [bears, ..] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    cast(&mut runner, P1, theirs, None);
    let copy = only_token(&runner, P0, "Faerie Artisans");
    cast(&mut runner, P1, bears, None);
    assert!(!on_battlefield(&runner, copy), "the original exiles it");
    assert_eq!(
        tokens(&runner, P0, BEARS).len(),
        2,
        "the original's token and the copy's own"
    );
}

/// CR 607.2c: a saved game keeps which object each token was created with.
#[test]
fn linked_source_survives_a_save() {
    let mut scenario = scenario();
    let artisans = add_faerie_artisans(&mut scenario, P0);
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    let [bears, giant, _] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    let soldiers = cast_bystanders(&mut runner, alarm);
    give_turn(&mut runner, P1);
    cast(&mut runner, P1, bears, None);
    let first = only_token(&runner, P0, BEARS);
    let link = runner.state().objects[&first].linked_ability_source;
    assert_eq!(
        link.expect("the token has a linked source").creator,
        ObjectIncarnationRef::from_object(&runner.state().objects[&artisans])
    );

    let restored = restore(&save(&runner)).expect("the saved game restores");
    let mut runner = GameRunner::from_state(restored);
    assert_eq!(runner.state().objects[&first].linked_ability_source, link);
    cast(&mut runner, P1, giant, None);
    assert!(!on_battlefield(&runner, first));
    only_token(&runner, P0, GIANT);
    assert_all_on_battlefield(&runner, &soldiers, "bystander");
}

/// CR 607.2c: replaying a recorded creation gives the token the link it was born with.
#[test]
fn replayed_birth_restores_the_linked_source() {
    let mut scenario = scenario();
    add_faerie_artisans(&mut scenario, P0);
    let [bears, ..] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);
    commit(&mut runner, P1, bears, None);
    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1, "the trigger waits");
    let mut before = runner.state().clone();
    settle(&mut runner);
    let token = only_token(&runner, P0, BEARS);
    let live = runner.state().objects[&token].linked_ability_source;
    assert!(live.is_some());

    let birth = runner
        .state()
        .resolved_rules_journal
        .entries()
        .iter()
        .filter_map(|entry| entry.command.as_ref())
        .find(|command| {
            matches!(command, ResolvedRulesCommand::TokenCreation(birth) if birth.object.object_id == token)
        })
        .expect("the birth is journaled")
        .clone();
    try_apply_resolved_command(&mut before, &birth).expect("the birth replays");
    assert_eq!(before.objects[&token].linked_ability_source, live);
}

/// CR 607.2c: Tombstone Stairwell destroys the Tombspawn it made for every player and no other
/// token. P1's turn has no cumulative upkeep payment.
fn stairwell_board() -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut scenario = scenario();
    let stairwell = scenario
        .add_enchantment_from_oracle(P0, "Tombstone Stairwell", "")
        .from_oracle_text_with_keywords(&["Cumulative upkeep"], TOMBSTONE_STAIRWELL)
        .id();
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    let disenchant = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db());
    scenario.add_creature_to_graveyard(P0, BEARS, 2, 2);
    scenario.add_creature_to_graveyard(P1, GIANT, 3, 3);
    scenario.add_creature_to_graveyard(P1, PIKER, 2, 1);
    let mut runner = scenario.build();
    let soldiers = cast_bystanders(&mut runner, alarm);
    play_until(&mut runner, |state| at(state, P1, Phase::PreCombatMain));
    assert_eq!(tokens(&runner, P0, "Tombspawn").len(), 1);
    assert_eq!(tokens(&runner, P1, "Tombspawn").len(), 2);
    assert_all_on_battlefield(&runner, &soldiers, "bystander");
    (runner, stairwell, disenchant, soldiers)
}

fn assert_only_tombspawn_destroyed(runner: &GameRunner, soldiers: &[ObjectId]) {
    assert_eq!(tokens(runner, P0, "Tombspawn"), vec![]);
    assert_eq!(tokens(runner, P1, "Tombspawn"), vec![]);
    assert_all_on_battlefield(runner, soldiers, "bystander");
}

#[test]
fn tombstone_stairwell_destroys_only_its_tombspawn_at_the_end_step() {
    let (mut runner, stairwell, _, soldiers) = stairwell_board();
    play_until(&mut runner, |state| at(state, P1, Phase::End));
    assert!(on_battlefield(&runner, stairwell));
    assert_only_tombspawn_destroyed(&runner, &soldiers);
}

#[test]
fn tombstone_stairwell_destroys_only_its_tombspawn_when_it_leaves() {
    let (mut runner, stairwell, disenchant, soldiers) = stairwell_board();
    cast(&mut runner, P0, disenchant, Some(stairwell));
    assert!(!on_battlefield(&runner, stairwell));
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert_only_tombspawn_destroyed(&runner, &soldiers);
}

/// Arcane Artisan with its ability on the stack, targeting P0, whose hand holds Grizzly Bears.
struct ArtisanBoard {
    runner: GameRunner,
    artisan: ObjectId,
    bears: ObjectId,
    murder: ObjectId,
    soldiers: Vec<ObjectId>,
}

fn arcane_artisan_activated() -> ArtisanBoard {
    let mut scenario = scenario();
    let artisan = scenario
        .add_creature_from_oracle(P0, "Arcane Artisan", 0, 3, ARCANE_ARTISAN)
        .id();
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db());
    let bears = creature_card(&mut scenario, P0, BEARS, 2, 2);
    let mut runner = scenario.build();
    let soldiers = cast_bystanders(&mut runner, alarm);
    activate_artisan(&mut runner, artisan);
    ArtisanBoard {
        runner,
        artisan,
        bears,
        murder,
        soldiers,
    }
}

/// The index of `source`'s one activated ability.
fn activated_ability(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| ability.cost.is_some())
        .expect("an activated ability")
}

/// P0 activates `artisan`, targeting P0.
fn activate_artisan(runner: &mut GameRunner, artisan: ObjectId) {
    fund(runner, P0);
    let index = activated_ability(runner, artisan);
    runner
        .act(GameAction::ActivateAbility {
            source_id: artisan,
            ability_index: index,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("activate Arcane Artisan");
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P0)),
        })
        .expect("target P0");
    assert_eq!(runner.state().stack.len(), 1);
}

/// Resolves the activated ability, exiling Grizzly Bears, and returns the token copy.
fn resolve_artisan(board: &mut ArtisanBoard) -> ObjectId {
    exile_from_hand(&mut board.runner, board.bears, BEARS)
}

/// Resolves the activated ability, exiling the creature card `card` named `name`, and returns the
/// token copy.
fn exile_from_hand(runner: &mut GameRunner, card: ObjectId, name: &str) -> ObjectId {
    for _ in 0..20 {
        if matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ) {
            runner
                .act(GameAction::SelectCards { cards: vec![card] })
                .expect("exile the creature card");
            continue;
        }
        if runner.state().stack.is_empty() {
            break;
        }
        runner.act(GameAction::PassPriority).expect("pass");
    }
    assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
    only_token(runner, P0, name)
}

/// CR 603.7e + CR 607.2c: the delayed trigger the leaves ability creates still names the tokens
/// created with the Artisan that left.
#[test]
fn arcane_artisan_delayed_exile_names_its_own_tokens() {
    let mut board = arcane_artisan_activated();
    let token = resolve_artisan(&mut board);
    let ArtisanBoard {
        mut runner,
        artisan,
        murder,
        soldiers,
        ..
    } = board;
    cast(&mut runner, P0, murder, Some(artisan));
    assert_eq!(runner.state().objects[&artisan].zone, Zone::Graveyard);
    assert!(
        on_battlefield(&runner, token),
        "exiled only at the next end step"
    );
    play_until(&mut runner, |state| at(state, P0, Phase::End));
    assert!(!on_battlefield(&runner, token), "the Artisan's token");
    assert_all_on_battlefield(&runner, &soldiers, "bystander");
}

/// Ruling: "If Arcane Artisan leaves the battlefield before its activated ability has resolved, the
/// token that ability creates will still be exiled at the beginning of the next end step."
#[test]
fn arcane_artisan_token_made_after_it_left_is_exiled_too() {
    let mut board = arcane_artisan_activated();
    let (artisan, murder) = (board.artisan, board.murder);
    commit(&mut board.runner, P0, murder, Some(artisan));
    board.runner.pass_both_players();
    assert_eq!(board.runner.state().objects[&artisan].zone, Zone::Graveyard);
    let token = resolve_artisan(&mut board);
    let ArtisanBoard {
        mut runner,
        soldiers,
        ..
    } = board;
    play_until(&mut runner, |state| at(state, P0, Phase::End));
    assert!(!on_battlefield(&runner, token), "the Artisan's token");
    assert_all_on_battlefield(&runner, &soldiers, "bystander");
}

/// CR 603.7e + CR 607.2c + CR 603.3b: two Arcane Artisans leave in one turn. Each delayed trigger
/// names its own Artisan's token, so P0 orders the two, and the first to resolve exiles only that
/// one.
#[test]
fn two_arcane_artisans_delayed_triggers_each_exile_their_own_token() {
    let mut scenario = scenario();
    let artisans = [(); 2].map(|()| {
        scenario
            .add_creature_from_oracle(P0, "Arcane Artisan", 0, 3, ARCANE_ARTISAN)
            .id()
    });
    let murders = [(); 2].map(|()| scenario.add_real_card(P0, "Murder", Zone::Hand, db()));
    let bears = creature_card(&mut scenario, P0, BEARS, 2, 2);
    let giant = creature_card(&mut scenario, P0, GIANT, 3, 3);
    let mut runner = scenario.build();
    activate_artisan(&mut runner, artisans[0]);
    let bears_token = exile_from_hand(&mut runner, bears, BEARS);
    activate_artisan(&mut runner, artisans[1]);
    let giant_token = exile_from_hand(&mut runner, giant, GIANT);
    for (murder, artisan) in murders.into_iter().zip(artisans) {
        cast(&mut runner, P0, murder, Some(artisan));
        assert_eq!(runner.state().objects[&artisan].zone, Zone::Graveyard);
    }
    assert_all_on_battlefield(&runner, &[bears_token, giant_token], "until the end step");

    play_until(&mut runner, |state| {
        state.phase == Phase::End
            && (!state.stack.is_empty()
                || matches!(state.waiting_for, WaitingFor::OrderTriggers { .. }))
    });
    let WaitingFor::OrderTriggers { player, triggers } = &runner.state().waiting_for else {
        panic!("P0 orders the two: {:?}", runner.state().waiting_for);
    };
    assert_eq!((*player, triggers.len()), (P0, 2));
    runner
        .act(GameAction::OrderTriggers { order: vec![0, 1] })
        .expect("order the two");
    assert_eq!(runner.state().stack.len(), 2);

    let creator = runner
        .state()
        .stack
        .back()
        .and_then(|entry| entry.ability())
        .and_then(|ability| ability.context.delayed_linked_source)
        .expect("a delayed trigger names its creator")
        .creator
        .object_id;
    let (own, other) = if creator == artisans[0] {
        (bears_token, giant_token)
    } else {
        assert_eq!(creator, artisans[1]);
        (giant_token, bears_token)
    };
    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1, "reach: the first resolved");
    assert!(!on_battlefield(&runner, own), "its own Artisan's token");
    assert!(on_battlefield(&runner, other), "the other Artisan's token");
    settle(&mut runner);
    assert!(!on_battlefield(&runner, other), "exiled by its own trigger");
}

/// CR 603.3b + CR 603.7e: Mishra's Bauble, "{T}, Sacrifice this artifact: Look at the top card of
/// target player's library. Draw a card at the beginning of the next turn's upkeep." Two Baubles'
/// draws are the same ability, so there is nothing to order.
#[test]
fn two_mishras_baubles_draws_need_no_ordering() {
    let mut scenario = scenario();
    let baubles =
        [(); 2].map(|()| scenario.add_real_card(P0, "Mishra's Bauble", Zone::Battlefield, db()));
    let mut runner = scenario.build();
    for bauble in baubles {
        let ability = activated_ability(&runner, bauble);
        runner.activate(bauble, ability).target_player(P1).resolve();
        settle(&mut runner);
        assert_eq!(runner.state().objects[&bauble].zone, Zone::Graveyard);
    }
    assert_eq!(delayed_creators(&runner).len(), 2, "reach: two creators");

    play_until(&mut runner, |state| {
        state.active_player == P1
            && state.phase == Phase::Upkeep
            && (!state.stack.is_empty()
                || matches!(state.waiting_for, WaitingFor::OrderTriggers { .. }))
    });
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "nothing to order: {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().stack.len(), 2, "both draws triggered");
    let hand = |runner: &GameRunner| {
        runner
            .state()
            .players
            .iter()
            .find(|player| player.id == P0)
            .expect("P0")
            .hand
            .len()
    };
    let before = hand(&runner);
    settle(&mut runner);
    assert_eq!(hand(&runner), before + 2);
}

/// The different objects the waiting delayed triggers were created by.
fn delayed_creators(runner: &GameRunner) -> Vec<ObjectIncarnationRef> {
    let mut creators: Vec<ObjectIncarnationRef> = Vec::new();
    for trigger in &runner.state().delayed_triggers {
        let link = trigger.ability.context.delayed_linked_source;
        let creator = link.expect("a delayed trigger names its creator").creator;
        if !creators.contains(&creator) {
            creators.push(creator);
        }
    }
    creators
}

/// CR 608.2 + CR 603.7e: Kiki-Jiki, Mirror Breaker, "{T}: Create a token that's a copy of target
/// nonlegendary creature you control, except it has haste. Sacrifice it at the beginning of the
/// next end step.", is blinked between two activations, so two objects made the tokens. Resolve
/// All still takes both sacrifices as one run.
#[test]
fn two_makers_delayed_sacrifices_resolve_as_one_run() {
    let mut scenario = scenario();
    let kiki = scenario.add_real_card(P0, "Kiki-Jiki, Mirror Breaker", Zone::Battlefield, db());
    let bears = scenario.add_creature(P0, BEARS, 2, 2).id();
    let cloudshift = scenario.add_real_card(P0, "Cloudshift", Zone::Hand, db());
    let mut runner = scenario.build();
    let copy_bears = |runner: &mut GameRunner| {
        let ability = activated_ability(runner, kiki);
        runner
            .activate(kiki, ability)
            .target_object(bears)
            .resolve();
        settle(runner);
    };
    copy_bears(&mut runner);
    cast(&mut runner, P0, cloudshift, Some(kiki));
    copy_bears(&mut runner);
    assert_eq!(tokens(&runner, P0, BEARS).len(), 2);
    let creators = delayed_creators(&runner);
    assert_eq!(creators.len(), 2, "reach: two creators: {creators:?}");

    play_until(&mut runner, |state| {
        state.phase == Phase::End
            && state.stack.len() == 2
            && matches!(state.waiting_for, WaitingFor::Priority { player: P0 })
    });
    engine::game::perf_counters::reset();
    runner
        .act(GameAction::BeginResolveAll {
            max_resolutions: 0,
            scope: ResolveAllScope::Own,
        })
        .expect("P0 presses Resolve All");
    let counters = engine::game::perf_counters::snapshot();
    assert_eq!(
        (
            counters.stack_batch_plans,
            counters.stack_batched_entries,
            runner.state().stack.len()
        ),
        (1, 2, 0),
        "one run takes both sacrifices"
    );
    assert_eq!(tokens(&runner, P0, BEARS), vec![]);
    assert!(on_battlefield(&runner, bears), "the copied creature stays");
}

/// CR 607.2c, Dual Nature's third ability only. This test does not release the card: its second
/// ability ("Whenever a nontoken creature leaves the battlefield, exile all tokens with the same
/// name as that creature.") does nothing yet, because no event binds "that creature" for a mass
/// exile, so the card keeps its confirmed-misparse row.
#[test]
fn dual_nature_leaves_exiles_only_its_tokens() {
    let mut scenario = scenario();
    let dual_nature = scenario
        .add_enchantment_from_oracle(P0, "Dual Nature", DUAL_NATURE)
        .id();
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    let disenchant = scenario.add_real_card(P0, "Disenchant", Zone::Hand, db());
    let [bears, ..] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    let soldiers = cast_bystanders(&mut runner, alarm);
    give_turn(&mut runner, P1);
    cast(&mut runner, P1, bears, None);
    let copy = only_token(&runner, P1, BEARS);

    cast(&mut runner, P0, disenchant, Some(dual_nature));
    assert!(!on_battlefield(&runner, dual_nature));
    assert!(!on_battlefield(&runner, copy), "created with Dual Nature");
    assert!(on_battlefield(&runner, bears), "the nontoken creature");
    assert_all_on_battlefield(&runner, &soldiers, "bystander");
}

/// CR 607.5: while Mirrorweave makes it a copy, the Artisans has another object's linked pair,
/// which cannot refer to what its own printed pair created, or the reverse.
#[test]
fn mirrorweave_copied_pair_is_not_linked_to_the_artisans_own_pair() {
    let mut scenario = scenario();
    add_faerie_artisans(&mut scenario, P0);
    let theirs = add_faerie_artisans(&mut scenario, P1);
    let mirrorweave = scenario.add_real_card(P0, "Mirrorweave", Zone::Hand, db());
    let [bears, giant, piker] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    cast(&mut runner, P1, bears, None);
    let own = only_token(&runner, P0, BEARS);

    commit(&mut runner, P1, giant, None);
    commit(&mut runner, P0, mirrorweave, Some(theirs));
    runner.pass_both_players();
    assert_eq!(
        runner.state().objects[&own].name,
        "Faerie Artisans",
        "reach: the token is a copy of the Artisans"
    );
    settle(&mut runner);
    let copied_pair = tokens(&runner, P0, GIANT);
    assert_eq!(
        copied_pair.len(),
        2,
        "the Artisans and the token each make one"
    );
    assert!(
        on_battlefield(&runner, own),
        "the copied pair does not refer to the printed pair's token"
    );

    play_until(&mut runner, |state| at(state, P0, Phase::PreCombatMain));
    play_until(&mut runner, |state| at(state, P1, Phase::PreCombatMain));
    assert_eq!(
        runner.state().objects[&own].name,
        BEARS,
        "Mirrorweave ended"
    );
    cast(&mut runner, P1, piker, None);
    only_token(&runner, P0, PIKER);
    assert!(!on_battlefield(&runner, own), "the printed pair's token");
    assert_all_on_battlefield(&runner, &copied_pair, "the copied pair's token");
}

/// CR 607.5 + CR 707.2: the pair Clone copies is linked within itself.
#[test]
fn clone_of_faerie_artisans_exiles_its_own_earlier_token() {
    let mut scenario = scenario();
    let artisans = add_faerie_artisans(&mut scenario, P0);
    let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, db());
    let [bears, giant, _] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    fund(&mut runner, P0);
    runner
        .cast(clone)
        .accept_optional()
        .replacement_choice(0)
        .copy_target(artisans)
        .resolve();
    settle(&mut runner);
    assert_eq!(
        runner.state().objects[&clone].name,
        "Faerie Artisans",
        "reach: Clone copies the Artisans"
    );
    give_turn(&mut runner, P1);

    cast(&mut runner, P1, bears, None);
    assert_eq!(tokens(&runner, P0, BEARS).len(), 2, "one token each");
    cast(&mut runner, P1, giant, None);
    assert_eq!(tokens(&runner, P0, BEARS), vec![], "each exiles its own");
    assert_eq!(tokens(&runner, P0, GIANT).len(), 2);
}

/// CR 607.2c, ruling: "Only Tetravites from this specific Tetravus may be used for the ability."
/// "You may exile any number of tokens ... put that many +1/+1 counters on this creature" counts
/// the tokens exiled, not the tokens it could have exiled.
#[test]
fn tetravus_exiles_its_own_tetravites_for_that_many_counters() {
    for exiled in [1, 2] {
        assert_tetravus_exiles(exiled);
    }
}

fn assert_tetravus_exiles(exiled: usize) {
    let mut scenario = tetravus_scenario();
    let tetravus = add_tetravus(&mut scenario);
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    let mut runner = scenario.build();

    // First upkeep: remove two counters for two Tetravites; decline the exile.
    runner.advance_to_phase(Phase::Upkeep);
    upkeep(&mut runner, "remove", |runner| {
        let WaitingFor::RemoveCountersChoice { .. } = runner.state().waiting_for else {
            return false;
        };
        remove_two_counters(runner, tetravus);
        true
    });
    let tetravites = tokens(&runner, P0, "Tetravite");
    assert_eq!(tetravites.len(), 2);
    assert_eq!(plus_counters(&runner, tetravus), 1);
    let soldiers = cast_bystanders(&mut runner, alarm);

    // P0's next upkeep: exile the chosen Tetravites; decline the removal.
    play_to_next_upkeep(&mut runner);
    let mut offered = Vec::new();
    upkeep(&mut runner, "exile", |runner| {
        let WaitingFor::EffectZoneChoice { cards, .. } = &runner.state().waiting_for else {
            return false;
        };
        offered = cards.clone();
        runner
            .act(GameAction::SelectCards {
                cards: tetravites[..exiled].to_vec(),
            })
            .expect("exile the chosen Tetravites");
        true
    });
    offered.sort();
    assert_eq!(offered, tetravites, "only this Tetravus's tokens");
    assert_eq!(tokens(&runner, P0, "Tetravite"), tetravites[exiled..]);
    assert_all_on_battlefield(&runner, &soldiers, "bystander");
    assert_eq!(
        plus_counters(&runner, tetravus),
        1 + exiled as u32,
        "one counter for each token exiled"
    );
}

/// A game before P0's first upkeep whose libraries outlast every turn a row takes.
fn tetravus_scenario() -> GameScenario {
    let mut scenario = scenario();
    scenario.at_phase(Phase::Untap);
    scenario
}

/// P0's Tetravus with its three +1/+1 counters.
fn add_tetravus(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Tetravus", 1, 1)
        .as_artifact_creature()
        .from_oracle_text_with_keywords(&["Flying"], TETRAVUS)
        .with_plus_counters(3)
        .id()
}

fn plus_counters(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id]
        .counters(engine::game::object_reads::Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

/// Answers `tetravus`'s removal prompt with two counters.
fn remove_two_counters(runner: &mut GameRunner, tetravus: ObjectId) {
    runner
        .act(GameAction::ChooseCountersToRemove {
            response: engine::types::game_state::CounterRemovalResponse::Remove(vec![
                engine::types::game_state::CounterCostChoice {
                    object_id: tetravus,
                    counter_type: CounterType::Plus1Plus1,
                    count: 2,
                },
            ]),
        })
        .expect("remove two counters");
}

/// Plays from P0's main phase to the first prompt of P0's next upkeep.
fn play_to_next_upkeep(runner: &mut GameRunner) {
    play_until(runner, |state| at(state, P1, Phase::PreCombatMain));
    play_until(runner, |state| {
        state.active_player == P0
            && matches!(
                state.waiting_for,
                WaitingFor::OrderTriggers { .. } | WaitingFor::OptionalEffectChoice { .. }
            )
    });
}

/// Ruling: "Only Tetravites from this specific Tetravus may be used for the ability. Ones from a
/// different Tetravus can't."
#[test]
fn two_tetravuses_are_each_offered_only_their_own_tetravites() {
    let mut scenario = tetravus_scenario();
    let pair = [(); 2].map(|()| add_tetravus(&mut scenario));
    let mut runner = scenario.build();

    // First upkeep: each removes two counters for two Tetravites; decline both exiles.
    let mut made: Vec<(ObjectId, Vec<ObjectId>)> = Vec::new();
    runner.advance_to_phase(Phase::Upkeep);
    upkeep(&mut runner, "remove", |runner| {
        let WaitingFor::RemoveCountersChoice { available, .. } = &runner.state().waiting_for else {
            return false;
        };
        let [budget] = available.as_slice() else {
            panic!("one Tetravus's own counters: {available:?}");
        };
        let tetravus = budget.object_id;
        let before = tokens(runner, P0, "Tetravite");
        remove_two_counters(runner, tetravus);
        let mut new = tokens(runner, P0, "Tetravite");
        new.retain(|id| !before.contains(id));
        assert_eq!(new.len(), 2, "two Tetravites from {tetravus:?}");
        made.push((tetravus, new));
        true
    });
    made.sort();
    assert_eq!(made.iter().map(|(id, _)| *id).collect::<Vec<_>>(), pair);

    // P0's next upkeep: each exiles everything it is offered; decline both removals.
    play_to_next_upkeep(&mut runner);
    let mut offered: Vec<(ObjectId, Vec<ObjectId>)> = Vec::new();
    upkeep(&mut runner, "exile", |runner| {
        let WaitingFor::EffectZoneChoice {
            cards, source_id, ..
        } = &runner.state().waiting_for
        else {
            return false;
        };
        let (source, mut cards) = (*source_id, cards.clone());
        cards.sort();
        offered.push((source, cards.clone()));
        runner
            .act(GameAction::SelectCards { cards })
            .expect("exile the offered Tetravites");
        true
    });
    offered.sort();
    assert_eq!(offered, made, "each is offered only its own");
    assert_eq!(tokens(&runner, P0, "Tetravite"), vec![]);
    assert_eq!(pair.map(|id| plus_counters(&runner, id)), [3, 3]);
}

/// Plays P0's upkeep to the main phase, accepting the optional instruction whose text has
/// `accepted` and declining the other. `answer` answers the instruction's own prompt.
fn upkeep(
    runner: &mut GameRunner,
    accepted: &str,
    mut answer: impl FnMut(&mut GameRunner) -> bool,
) {
    let mut taken = false;
    for _ in 0..60 {
        if at(runner.state(), P0, Phase::PreCombatMain) {
            assert!(taken, "the instruction to {accepted} was carried out");
            return;
        }
        if answer(runner) {
            taken = true;
            continue;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            WaitingFor::OptionalEffectChoice { description, .. } => {
                GameAction::DecideOptionalEffect {
                    accept: description
                        .as_deref()
                        .is_some_and(|text| text.to_lowercase().contains(accepted)),
                }
            }
            other => panic!("unexpected upkeep prompt {other:?}"),
        };
        runner.act(action).expect("play the upkeep");
    }
    panic!("the upkeep did not end: {:?}", runner.state().waiting_for);
}

/// `player` casts `spell` for its mutate cost and it merges with `host` on `side`. The triggers the
/// merge caused wait.
fn mutate(
    runner: &mut GameRunner,
    player: PlayerId,
    spell: ObjectId,
    host: ObjectId,
    side: MergeSide,
) {
    give_priority(runner, player);
    fund(runner, player);
    runner
        .cast(spell)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(host)
        .commit();
    runner.pass_both_players();
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::MutateMergeChoice { player: chooser, .. } if chooser == player),
        "{player:?} places the spell: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseMutateMergeSide { side })
        .expect("place the spell");
    assert!(
        runner.state().objects[&host]
            .merged_components
            .contains(&spell),
        "reach: the spell merged"
    );
}

/// The set of abilities `token` was created within, and the object they were on.
fn link(runner: &GameRunner, token: ObjectId) -> (ObjectId, CharacteristicSetRef) {
    let link = runner.state().objects[&token]
        .linked_ability_source
        .expect("the token has a linked source");
    (link.creator.object_id, link.characteristic_set)
}

fn assert_pile(runner: &GameRunner, host: ObjectId, name: &str, components: usize) {
    let pile = &runner.state().objects[&host];
    assert_eq!(pile.name, name, "reach: the topmost component");
    assert_eq!(pile.merged_components.len(), components);
}

/// P0's Faerie Artisans with Gemrazer mutated onto it on `side` after it made a Grizzly Bears
/// token. P1 has priority in their main phase.
struct MutatedArtisans {
    runner: GameRunner,
    artisans: ObjectId,
    first: ObjectId,
    giant: ObjectId,
    piker: ObjectId,
}

fn mutated_artisans(side: MergeSide) -> MutatedArtisans {
    let mut scenario = scenario();
    let artisans = add_faerie_artisans(&mut scenario, P0);
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let [bears, giant, piker] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);
    cast(&mut runner, P1, bears, None);
    let first = only_token(&runner, P0, BEARS);
    assert_eq!(link(&runner, first), (artisans, CharacteristicSetRef::Own));

    let incarnation = runner.state().objects[&artisans].incarnation;
    give_turn(&mut runner, P0);
    mutate(&mut runner, P0, gemrazer, artisans, side);
    settle(&mut runner);
    let name = match side {
        MergeSide::Top => "Gemrazer",
        MergeSide::Bottom => "Faerie Artisans",
    };
    assert_pile(&runner, artisans, name, 2);
    assert_eq!(runner.state().objects[&artisans].incarnation, incarnation);
    give_turn(&mut runner, P1);
    MutatedArtisans {
        runner,
        artisans,
        first,
        giant,
        piker,
    }
}

fn assert_mutated_artisans_keeps_its_tokens(side: MergeSide) {
    let MutatedArtisans {
        mut runner,
        first,
        giant,
        piker,
        ..
    } = mutated_artisans(side);
    cast(&mut runner, P1, giant, None);
    let second = only_token(&runner, P0, GIANT);
    assert!(
        !on_battlefield(&runner, first),
        "made before the merge by the same object"
    );
    cast(&mut runner, P1, piker, None);
    only_token(&runner, P0, PIKER);
    assert!(!on_battlefield(&runner, second), "made while merged");
}

/// CR 702.140e + CR 731.2c + CR 607.2c: the merged permanent is the same object with the same
/// ability, so the tokens it made before the merge were created with it.
#[test]
fn mutate_over_faerie_artisans_keeps_its_tokens() {
    assert_mutated_artisans_keeps_its_tokens(MergeSide::Top);
}

#[test]
fn mutate_under_faerie_artisans_keeps_its_tokens() {
    assert_mutated_artisans_keeps_its_tokens(MergeSide::Bottom);
}

/// CR 607.2c: a game saved while the merged permanent's trigger waits keeps which triggers are the
/// Artisans' own.
#[test]
fn a_mutated_artisans_finds_its_tokens_after_a_save() {
    let MutatedArtisans {
        mut runner,
        artisans,
        first,
        giant,
        ..
    } = mutated_artisans(MergeSide::Top);
    commit(&mut runner, P1, giant, None);
    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1, "the trigger waits");
    let record = runner.state().merge_survivor_triggers.clone();
    assert_eq!(record.len(), 1, "one merge");

    let restored = restore(&save(&runner)).expect("the saved game restores");
    let mut runner = GameRunner::from_state(restored);
    assert_pile(&runner, artisans, "Gemrazer", 2);
    assert_eq!(runner.state().merge_survivor_triggers, record);
    assert!(on_battlefield(&runner, first));
    settle(&mut runner);
    only_token(&runner, P0, GIANT);
    assert!(!on_battlefield(&runner, first));
}

/// CR 607.2c, ruling: "If you control multiple Faerie Artisans, each one's ability only exiles
/// tokens created with the ability of that specific Faerie Artisans." It holds through two merges.
#[test]
fn a_second_mutate_and_a_second_artisans_keep_their_own_tokens() {
    let mut scenario = scenario();
    let a = add_faerie_artisans(&mut scenario, P0);
    let b = add_faerie_artisans(&mut scenario, P0);
    let gemrazers = [(); 2].map(|()| scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db()));
    let [bears, giant, piker] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);
    cast(&mut runner, P1, bears, None);
    let made_by = |runner: &GameRunner, creator: ObjectId| {
        let found = tokens(runner, P0, BEARS);
        assert_eq!(found.len(), 2, "one token each");
        found
            .into_iter()
            .find(|&token| link(runner, token).0 == creator)
            .expect("a token of each Artisans")
    };
    let (of_a, of_b) = (made_by(&runner, a), made_by(&runner, b));

    give_turn(&mut runner, P0);
    mutate(&mut runner, P0, gemrazers[0], a, MergeSide::Top);
    settle(&mut runner);
    give_turn(&mut runner, P1);
    commit(&mut runner, P1, giant, None);
    runner.pass_both_players();
    order_triggers(&mut runner, |trigger| trigger.source_id == a);
    let top = runner.state().stack.back().expect("a trigger waits");
    assert_eq!(top.source_id, a, "reach: A's trigger resolves first");
    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1, "B's trigger waits");
    assert!(!on_battlefield(&runner, of_a), "created with A");
    assert!(on_battlefield(&runner, of_b), "created with B");
    settle(&mut runner);
    assert_eq!(tokens(&runner, P0, BEARS), vec![]);
    assert_eq!(tokens(&runner, P0, GIANT).len(), 2);

    give_turn(&mut runner, P0);
    mutate(&mut runner, P0, gemrazers[1], a, MergeSide::Top);
    settle(&mut runner);
    assert_pile(&runner, a, "Gemrazer", 3);
    give_turn(&mut runner, P1);
    cast(&mut runner, P1, piker, None);
    assert_eq!(tokens(&runner, P0, GIANT), vec![], "each exiles its own");
    assert_eq!(tokens(&runner, P0, PIKER).len(), 2);
}

/// Answers the ordering prompt so that the one trigger `on_top` picks goes on the stack last
/// (CR 405.3) and resolves first.
fn order_triggers(
    runner: &mut GameRunner,
    on_top: impl Fn(&engine::types::game_state::PendingTriggerSummary) -> bool,
) {
    let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for else {
        panic!("triggers to order: {:?}", runner.state().waiting_for);
    };
    let mut order: Vec<usize> = (0..triggers.len()).collect();
    order.sort_by_key(|&index| on_top(&triggers[index]));
    assert_eq!(
        triggers.iter().filter(|trigger| on_top(trigger)).count(),
        1,
        "one trigger goes on top: {triggers:?}"
    );
    runner
        .act(GameAction::OrderTriggers { order })
        .expect("order the triggers");
}

/// Answers the owner's private arrangement (CR 731.3a) of `pile`'s components on top of P0's
/// library, which only a merged permanent put into a library asks for.
fn arrange_components(runner: &mut GameRunner, pile: &[ObjectId]) {
    assert!(
        matches!(
            &runner.state().waiting_for,
            WaitingFor::DigRestSplitChoice { player: P0, cards, .. }
                if cards.len() == pile.len() && pile.iter().all(|card| cards.contains(card))
        ),
        "P0 arranges the components: {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: pile.to_vec(),
        })
        .expect("arrange the components");
    assert_all_in(runner, pile, Zone::Library);
}

fn assert_all_in(runner: &GameRunner, ids: &[ObjectId], zone: Zone) {
    for id in ids {
        assert_eq!(runner.state().objects[id].zone, zone, "{id:?}");
    }
}

/// CR 603.10a + CR 607.2c, ruling: "If Arcane Artisan leaves the battlefield before its activated
/// ability has resolved, the token that ability creates will still be exiled at the beginning of
/// the next end step." The ability was activated while the Artisan was merged. Arcane Artisan is a
/// Human, so Amoeboid Changeling makes it a legal host (CR 702.140a).
#[test]
fn a_merged_arcane_artisan_that_dies_still_exiles_the_token_made_later() {
    let mut scenario = scenario();
    let artisan = scenario.add_real_card(P0, "Arcane Artisan", Zone::Battlefield, db());
    let changeling = scenario.add_real_card(P0, "Amoeboid Changeling", Zone::Battlefield, db());
    let alarm = scenario.add_real_card(P0, "Raise the Alarm", Zone::Hand, db());
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db());
    let bears = creature_card(&mut scenario, P0, BEARS, 2, 2);
    let mut runner = scenario.build();
    runner.state_mut().all_creature_types = db().creature_type_vocabulary().to_vec();
    let soldiers = cast_bystanders(&mut runner, alarm);
    let is_human = |runner: &GameRunner| {
        let types = &runner.state().objects[&artisan].card_types.subtypes;
        types.iter().any(|subtype| subtype == "Human")
    };
    assert!(is_human(&runner));
    runner
        .activate(changeling, 1)
        .target_object(artisan)
        .resolve();
    settle(&mut runner);
    assert!(!is_human(&runner), "the Changeling removes creature types");
    mutate(&mut runner, P0, gemrazer, artisan, MergeSide::Top);
    settle(&mut runner);
    assert_pile(&runner, artisan, "Gemrazer", 2);

    activate_artisan(&mut runner, artisan);
    commit(&mut runner, P0, murder, Some(artisan));
    runner.pass_both_players();
    assert_eq!(runner.state().objects[&artisan].zone, Zone::Graveyard);
    let token = exile_from_hand(&mut runner, bears, BEARS);
    play_until(&mut runner, |state| at(state, P0, Phase::End));
    assert!(!on_battlefield(&runner, token), "the Artisan's token");
    assert_all_on_battlefield(&runner, &soldiers, "bystander");
}

/// P0's Dual Nature, a creature through Opalescence, with `rider` mutated over it. It made one
/// token before the merge and one after, both P1's.
struct MergedDualNature {
    runner: GameRunner,
    pile: [ObjectId; 2],
    made: [ObjectId; 2],
    nontokens: [ObjectId; 2],
    /// P1's Elesh Norn, Grand Cenobite and P0's Griptide, still in hand.
    elesh_norn: ObjectId,
    griptide: ObjectId,
}

fn merged_dual_nature(rider: &str) -> MergedDualNature {
    let mut scenario = scenario();
    scenario.add_real_card(P0, "Opalescence", Zone::Battlefield, db());
    let dual_nature = scenario.add_real_card(P0, "Dual Nature", Zone::Battlefield, db());
    let spell = scenario.add_real_card(P0, rider, Zone::Hand, db());
    let griptide = scenario.add_real_card(P0, "Griptide", Zone::Hand, db());
    let elesh_norn = scenario.add_real_card(P1, "Elesh Norn, Grand Cenobite", Zone::Hand, db());
    let [bears, giant, _] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);
    cast(&mut runner, P1, bears, None);
    let before = only_token(&runner, P1, BEARS);
    assert_eq!(
        link(&runner, before),
        (dual_nature, CharacteristicSetRef::Own)
    );

    give_turn(&mut runner, P0);
    mutate(&mut runner, P0, spell, dual_nature, MergeSide::Top);
    settle(&mut runner);
    assert_pile(&runner, dual_nature, rider, 2);
    give_turn(&mut runner, P1);
    cast(&mut runner, P1, giant, None);
    let after = only_token(&runner, P1, GIANT);
    MergedDualNature {
        runner,
        pile: [spell, dual_nature],
        made: [before, after],
        nontokens: [bears, giant],
        elesh_norn,
        griptide,
    }
}

/// CR 603.10a + CR 731.3a + CR 607.2c: the leaves trigger is the merged permanent's, and names the
/// tokens made before the merge as well as after it.
#[test]
fn a_merged_dual_nature_put_into_the_library_exiles_every_token_it_made() {
    let MergedDualNature {
        mut runner,
        pile,
        made: [before, after],
        nontokens,
        griptide,
        ..
    } = merged_dual_nature("Gemrazer");
    commit(&mut runner, P0, griptide, Some(pile[1]));
    runner.pass_both_players();
    arrange_components(&mut runner, &pile);
    settle(&mut runner);
    assert!(!on_battlefield(&runner, before), "made before the merge");
    assert!(!on_battlefield(&runner, after), "made while merged");
    assert_all_on_battlefield(&runner, &nontokens, "nontoken");
}

/// CR 113.7a + CR 607.2c: the enters trigger of a merged Dual Nature that died to state-based
/// actions still makes a token created with it, which the leaves trigger then exiles.
#[test]
fn a_token_made_after_a_merged_dual_nature_died_to_state_based_actions_is_exiled() {
    let MergedDualNature {
        mut runner,
        pile,
        made,
        nontokens,
        elesh_norn,
        ..
    } = merged_dual_nature("Sea-Dasher Octopus");
    commit(&mut runner, P1, elesh_norn, None);
    runner.pass_both_players();
    assert_all_in(&runner, &pile, Zone::Graveyard);
    order_triggers(&mut runner, |trigger| {
        trigger.description.contains("nontoken creature enters")
    });
    runner.pass_both_players();
    let WaitingFor::ChooseLegend { candidates, .. } = &runner.state().waiting_for else {
        panic!("the legend rule: {:?}", runner.state().waiting_for);
    };
    let token = *candidates
        .iter()
        .find(|&&id| id != elesh_norn)
        .expect("the token copy");
    runner
        .act(GameAction::ChooseLegend { keep: token })
        .expect("keep the token");
    assert!(on_battlefield(&runner, token));
    assert_eq!(runner.state().objects[&elesh_norn].zone, Zone::Graveyard);
    assert_all_on_battlefield(&runner, &made, "until the leaves trigger");

    settle(&mut runner);
    assert!(!on_battlefield(&runner, token), "made after it died");
    for id in made {
        assert!(!on_battlefield(&runner, id), "created with Dual Nature");
    }
    assert_all_on_battlefield(&runner, &nontokens, "nontoken");
}

const CAT: &str = "Cat";

/// CR 607.1 + CR 702.140e: Cubwarden's trigger is another ability of the merged permanent, so the
/// Cats it makes were not created with Faerie Artisans' ability.
#[test]
fn cubwardens_cats_are_not_created_with_faerie_artisans() {
    let mut scenario = scenario();
    let artisans = add_faerie_artisans(&mut scenario, P0);
    let cubwarden = scenario.add_real_card(P0, "Cubwarden", Zone::Hand, db());
    let gemrazer = scenario.add_real_card(P0, "Gemrazer", Zone::Hand, db());
    let [bears, giant, piker] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);
    cast(&mut runner, P1, bears, None);
    let first = only_token(&runner, P0, BEARS);

    give_turn(&mut runner, P0);
    mutate(&mut runner, P0, cubwarden, artisans, MergeSide::Top);
    settle(&mut runner);
    assert_pile(&runner, artisans, "Cubwarden", 2);
    let cats = tokens(&runner, P0, CAT);
    assert_eq!(cats.len(), 2);
    give_turn(&mut runner, P1);
    cast(&mut runner, P1, giant, None);
    let second = only_token(&runner, P0, GIANT);
    assert!(!on_battlefield(&runner, first), "created with the Artisans");
    assert_all_on_battlefield(&runner, &cats, "Cat");

    give_turn(&mut runner, P0);
    mutate(&mut runner, P0, gemrazer, artisans, MergeSide::Top);
    settle(&mut runner);
    assert_pile(&runner, artisans, "Gemrazer", 3);
    let cats = tokens(&runner, P0, CAT);
    assert_eq!(cats.len(), 4, "Cubwarden's trigger fires at each mutate");
    give_turn(&mut runner, P1);
    cast(&mut runner, P1, piker, None);
    only_token(&runner, P0, PIKER);
    assert!(
        !on_battlefield(&runner, second),
        "created with the Artisans"
    );
    assert_all_on_battlefield(&runner, &cats, "Cat");
}

/// CR 707.2 + CR 607.2c: a token copy of a merged Faerie Artisans and Cubwarden has both cards'
/// triggers as its own text, and still "created with this creature" is printed only on the Artisans.
/// The copy is mutated twice: its Cats stay, and the artifacts that it made before and after leave.
#[test]
fn cats_of_a_twice_mutated_copy_of_the_pile_are_not_created_with_its_artisans_ability() {
    for side in [MergeSide::Bottom, MergeSide::Top] {
        let mut scenario = scenario();
        let artisans = scenario.add_real_card(P0, "Faerie Artisans", Zone::Battlefield, db());
        let [cubwarden, counterpart, gemrazer, second_gemrazer] =
            ["Cubwarden", "Cackling Counterpart", "Gemrazer", "Gemrazer"]
                .map(|name| scenario.add_real_card(P0, name, Zone::Hand, db()));
        let [bears, giant, piker] = p1_creatures(&mut scenario);
        let mut runner = scenario.build();
        mutate(&mut runner, P0, cubwarden, artisans, MergeSide::Top);
        settle(&mut runner);
        cast(&mut runner, P0, counterpart, Some(artisans));
        let copy = only_token(&runner, P0, "Cubwarden");
        let made_by_copy = |runner: &GameRunner, name: &str| -> Vec<ObjectId> {
            let mut made = tokens(runner, P0, name);
            made.retain(|token| link(runner, *token).0 == copy);
            made
        };

        give_turn(&mut runner, P1);
        cast(&mut runner, P1, giant, None);
        let [first] = made_by_copy(&runner, GIANT)[..] else {
            panic!("the copy made one Hill Giant");
        };
        give_turn(&mut runner, P0);
        for spell in [gemrazer, second_gemrazer] {
            mutate(&mut runner, P0, spell, copy, side);
            settle(&mut runner);
        }
        assert_eq!(runner.state().objects[&copy].merged_components.len(), 3);
        let cats = made_by_copy(&runner, CAT);
        assert_eq!(
            cats.len(),
            4,
            "the copied Cubwarden triggers at each mutate"
        );

        give_turn(&mut runner, P1);
        cast(&mut runner, P1, bears, None);
        let [second] = made_by_copy(&runner, BEARS)[..] else {
            panic!("the copy made one Grizzly Bears");
        };
        assert!(!on_battlefield(&runner, first), "made before the mutations");
        assert_all_on_battlefield(&runner, &cats, "Cat");
        cast(&mut runner, P1, piker, None);
        assert_eq!(made_by_copy(&runner, PIKER).len(), 1);
        assert!(!on_battlefield(&runner, second), "made after the mutations");
        assert_all_on_battlefield(&runner, &cats, "Cat");
    }
}

/// CR 113.7a + CR 607.1 + CR 731.3a: the Artisans' trigger waits from the first merge and
/// Cubwarden's from the second when the pile is put into its owner's library. Each still belongs
/// to the component that supplied it.
#[test]
fn cats_stay_when_the_pile_is_put_into_the_library_under_two_waiting_triggers() {
    let mut scenario = scenario();
    let artisans = add_faerie_artisans(&mut scenario, P0);
    let cubwarden = scenario.add_real_card(P0, "Cubwarden", Zone::Hand, db());
    let octopus = scenario.add_real_card(P0, "Sea-Dasher Octopus", Zone::Hand, db());
    let griptide = scenario.add_real_card(P0, "Griptide", Zone::Hand, db());
    let [bears, giant, _] = p1_creatures(&mut scenario);
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);
    cast(&mut runner, P1, bears, None);
    let first = only_token(&runner, P0, BEARS);
    give_turn(&mut runner, P0);
    mutate(&mut runner, P0, cubwarden, artisans, MergeSide::Top);
    settle(&mut runner);
    assert_eq!(tokens(&runner, P0, CAT).len(), 2);

    give_turn(&mut runner, P1);
    commit(&mut runner, P1, giant, None);
    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1, "the Artisans' trigger waits");
    mutate(&mut runner, P0, octopus, artisans, MergeSide::Bottom);
    assert_eq!(runner.state().stack.len(), 2, "Cubwarden's waits above it");
    commit(&mut runner, P0, griptide, Some(artisans));
    runner.pass_both_players();
    arrange_components(&mut runner, &[cubwarden, artisans, octopus]);
    assert_eq!(runner.state().stack.len(), 2, "both triggers still wait");
    assert_eq!(tokens(&runner, P0, CAT).len(), 2);

    runner.pass_both_players();
    let cats = tokens(&runner, P0, CAT);
    assert_eq!(cats.len(), 4, "Cubwarden's trigger resolves first");
    assert!(on_battlefield(&runner, first));
    settle(&mut runner);
    only_token(&runner, P0, GIANT);
    assert!(!on_battlefield(&runner, first), "created with the Artisans");
    assert_all_on_battlefield(&runner, &cats, "Cat");
}
