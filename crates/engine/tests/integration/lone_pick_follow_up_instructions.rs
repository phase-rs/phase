//! "Return a card", "put a card" and "return a card at random" move the only
//! eligible card without asking which one. The rest of the instruction must then
//! follow that card exactly as it follows a chosen one, also when the move stops
//! for a question first (a commander's destination, "enter as a copy", the order
//! of two entry effects, an Aura's host).
//!
//! CR 608.2c: instructions are followed in the order written. Every row has three
//! players, uses the printed text, and answers each prompt through public
//! actions; a prompt no row expects fails it.

use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{AbilityKind, EffectKind, TargetRef};
use engine::types::actions::{GameAction, LearnOption};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, ReplacementChoiceKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const FORBIDDEN_CRYPT: &str = "If you would draw a card, return a card from your graveyard to \
your hand instead. If you can't, you lose the game.\nIf a card would be put into your graveyard \
from anywhere, exile that card instead.";
const REACH_THROUGH_MISTS: &str = "Draw a card.";
const DIVINATION: &str = "Draw two cards.";
const NOTION_THIEF: &str =
    "Flash\nIf an opponent would draw a card except the first one they draw \
in each of their draw steps, instead that player skips that draw and you draw a card.";
const CATALOG: &str = "Draw two cards, then discard a card.";
const ROOTS_OF_WISDOM: &str = "Mill three cards, then return a land card or Elf card from your \
graveyard to your hand. If you can't, draw a card. (To mill a card, put the top card of your \
library into your graveyard.)";
const EZURI: &str = "{G}: Regenerate another target Elf.\n{2}{G}{G}{G}: Elf creatures you control \
get +3/+3 and gain trample until end of turn.";
const INVENTIVE_ITERATION: &str = "(As this Saga enters and after your draw step, add a lore \
counter.)\nI — Return up to one target creature or planeswalker to its owner's hand.\nII — Return \
an artifact card from your graveyard to your hand. If you can't, draw a card.\nIII — Exile this \
Saga, then return it to the battlefield transformed under your control.";
const KARN: &str = "Whenever Karn blocks or becomes blocked, it gets -4/+4 until end of turn.\n\
{1}: Target noncreature artifact becomes an artifact creature with power and toughness each equal \
to its mana value until end of turn.";
const BONESPLITTER: &str = "Equipped creature gets +2/+0.\nEquip {1}";
const OUT_OF_THE_TOMBS: &str = "At the beginning of your upkeep, put two eon counters on this \
enchantment, then mill cards equal to the number of eon counters on it.\nIf you would draw a card \
while your library has no cards in it, instead return a creature card from your graveyard to the \
battlefield. If you can't, you lose the game.";
const CLONE: &str =
    "You may have this creature enter as a copy of any creature on the battlefield.";
const SOUL_WARDEN: &str = "Whenever another creature enters, you gain 1 life.";
const SPELUNKING: &str = "When this enchantment enters, draw a card, then you may put a land card \
from your hand onto the battlefield. If you put a Cave onto the battlefield this way, you gain 4 \
life.\nLands you control enter untapped.";
const ECHOING_DEEPS: &str = "You may have this land enter tapped as a copy of any land card in a \
graveyard, except it's a Cave in addition to its other types.\n{T}: Add {C}.";
const HIDDEN_COURTYARD: &str = "This land enters tapped.\n{T}: Add {W}.\n{4}{W}, {T}, Sacrifice \
this land: Discover 4. Activate only as a sorcery. (Exile cards from the top of your library until \
you exile a nonland card with mana value 4 or less. Cast it without paying its mana cost or put it \
into your hand. Put the rest on the bottom in a random order.)";
const STOMPING_GROUND: &str =
    "({T}: Add {R} or {G}.)\nAs this land enters, you may pay 2 life. If \
you don't, it enters tapped.";
const HOWLPACK_PIPER: &str = "This spell can't be countered.\n{1}{G}, {T}: You may put a creature \
card from your hand onto the battlefield. If it's a Wolf or Werewolf, untap this creature. \
Activate only as a sorcery.\nDaybound (If a player casts no spells during their own turn, it \
becomes night next turn.)";
const YOUNG_WOLF: &str = "Undying (When this creature dies, if it had no +1/+1 counters on it, \
return it to the battlefield under its owner's control with a +1/+1 counter on it.)";
const INVINCIBLE_IRON_MAN: &str =
    "Flying, haste\nAt the beginning of combat on your turn, you may \
put an artifact card from your hand onto the battlefield. If it's an Equipment, attach it to The \
Invincible Iron Man.";
const MASTERWORK_OF_INGENUITY: &str =
    "You may have this Equipment enter as a copy of any Equipment on the battlefield.";
const GHOULRAISER: &str =
    "When this creature enters, return a Zombie card at random from your graveyard to your hand.";
const WILHELT: &str =
    "Whenever another Zombie you control dies, if it didn't have decayed, create \
a 2/2 black Zombie creature token with decayed. (It can't block. When it attacks, sacrifice it at \
end of combat.)\nAt the beginning of your end step, you may sacrifice a Zombie. If you do, draw a \
card.";
const NETHERBORN_ALTAR: &str = "{T}, Put a soul counter on this artifact: Put your commander into \
your hand from the command zone. Then you lose 3 life for each soul counter on this artifact.";
const ILHARG: &str =
    "Trample\nWhenever Ilharg attacks, you may put a creature card from your hand \
onto the battlefield tapped and attacking. Return that creature to your hand at the beginning of \
the next end step.\nWhen Ilharg dies or is put into exile from the battlefield, you may put it \
into its owner's library third from the top.";
const DENRY_KLIN: &str = "Denry Klin enters with your choice of a +1/+1, first strike, or \
vigilance counter on it.\nWhenever a nontoken creature you control enters, if Denry Klin has \
counters on it, put the same number of each kind of counter on that creature.";
const KODAMA: &str = "Reach\nWhenever another permanent you control enters, if it wasn't put onto \
the battlefield with this ability, you may put a permanent card with equal or lesser mana value \
from your hand onto the battlefield.\nPartner (You can have two commanders if both have partner.)";
const EIDOLON_OF_BLOSSOMS: &str = "Constellation — Whenever this creature or another enchantment \
you control enters, draw a card.";
const PACIFISM: &str = "Enchant creature\nEnchanted creature can't attack or block.";
const HISTORIANS_WISDOM: &str =
    "Enchant artifact or creature\nWhen this Aura enters, if enchanted \
permanent is a creature with the greatest power among creatures on the battlefield, draw a card.\n\
As long as enchanted permanent is a creature, it gets +2/+1.";

const RITE_OF_HARMONY: &str = "Whenever a creature or enchantment you control enters this turn, \
draw a card.\nFlashback {2}{G}{W} (You may cast this card from your graveyard for its flashback \
cost. Then exile it.)";
const MIND_STONE: &str = "{T}: Add {C}.\n{1}, {T}, Sacrifice this artifact: Draw a card.";
const FIRST_DAY_OF_CLASS: &str = "Whenever a creature you control enters this turn, put a +1/+1 \
counter on it and it gains haste until end of turn.\nLearn. (You may reveal a Lesson card you own \
from outside the game and put it into your hand, or discard a card to draw a card.)";
const PREEMINENT_CAPTAIN: &str =
    "First strike (This creature deals combat damage before creatures \
without first strike.)\nWhenever this creature attacks, you may put a Soldier creature card from \
your hand onto the battlefield tapped and attacking.";
const YORE_TILLER_NEPHILIM: &str = "Whenever this creature attacks, return target creature card \
from your graveyard to the battlefield tapped and attacking.";
const TRISKELION: &str = "This creature enters with three +1/+1 counters on it.\nRemove a +1/+1 \
counter from this creature: It deals 1 damage to any target.";
const HARDENED_SCALES: &str = "If one or more +1/+1 counters would be put on a creature you \
control, that many plus one +1/+1 counters are put on it instead.";
const BRANCHING_EVOLUTION: &str = "If one or more +1/+1 counters would be put on a creature you \
control, twice that many +1/+1 counters are put on that creature instead.";
const ZOMBIFY: &str = "Return target creature card from your graveyard to the battlefield.";

/// Where a commander's owner can send it, and the zone that leaves it in.
const DESTINATIONS: [(&str, Zone); 2] = [("hand", Zone::Hand), ("command zone", Zone::Command)];

fn cost(shards: Vec<ManaCostShard>, generic: u32) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

fn main_phase(format: FormatConfig) -> GameScenario {
    let mut scenario = GameScenario::new_with_format(format, 3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn add_lands(scenario: &mut GameScenario, color: ManaColor, count: usize) {
    for _ in 0..count {
        scenario.add_basic_land(P0, color);
    }
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn eliminated(runner: &GameRunner, player: PlayerId) -> bool {
    runner.state().players[usize::from(player.0)].is_eliminated
}

fn act(runner: &mut GameRunner, action: GameAction, events: &mut Vec<GameEvent>) {
    let what = format!("{action:?}");
    events.extend(
        runner
            .act(action)
            .unwrap_or_else(|error| panic!("{what}: {error:?}"))
            .events,
    );
}

fn assert_priority(runner: &GameRunner, expected: PlayerId) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == expected
        ),
        "expected priority for {expected:?}, got {:?}",
        runner.state().waiting_for
    );
}

/// `player` holds priority with nothing left to resolve.
fn assert_done(runner: &GameRunner, player: PlayerId) {
    assert_priority(runner, player);
    assert!(runner.state().stack.is_empty());
    assert!(runner.state().resolution_stack.is_empty());
}

fn cast(runner: &mut GameRunner, spell: ObjectId, events: &mut Vec<GameEvent>) {
    let card_id = runner.state().objects[&spell].card_id;
    act(
        runner,
        GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        },
        events,
    );
    assert_priority(runner, P0);
}

fn activate(runner: &mut GameRunner, source: ObjectId, events: &mut Vec<GameEvent>) {
    let ability_index = runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| ability.kind == AbilityKind::Activated)
        .expect("the permanent has an activated ability");
    act(
        runner,
        GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        },
        events,
    );
    assert_priority(runner, P0);
}

/// Passes priority until the stack is empty or a prompt needs an answer.
fn resolve(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..60 {
        let state = runner.state();
        let passing =
            matches!(state.waiting_for, WaitingFor::Priority { .. }) && !state.stack.is_empty();
        if !passing {
            return;
        }
        events.extend(runner.pass_holding_team().expect("pass priority"));
    }
    panic!("the stack never emptied: {:?}", runner.state().waiting_for);
}

/// Passes priority with an empty stack until a triggered ability is on it.
fn pass_until_triggered(runner: &mut GameRunner, events: &mut Vec<GameEvent>) {
    for _ in 0..8 {
        if !runner.state().stack.is_empty() {
            return;
        }
        events.extend(runner.pass_holding_team().expect("pass priority"));
    }
    panic!("nothing triggered: {:?}", runner.state().waiting_for);
}

/// Answers a "you may" for P0.
fn decide(runner: &mut GameRunner, accept: bool, events: &mut Vec<GameEvent>) {
    match &runner.state().waiting_for {
        WaitingFor::OptionalEffectChoice { player, .. } => assert_eq!(*player, P0),
        other => panic!("expected the \"you may\" question, got {other:?}"),
    }
    act(runner, GameAction::DecideOptionalEffect { accept }, events);
}

/// P0 is asked to choose one of exactly `offered` and picks `card`.
fn choose_card(
    runner: &mut GameRunner,
    offered: &[ObjectId],
    card: ObjectId,
    events: &mut Vec<GameEvent>,
) {
    match &runner.state().waiting_for {
        WaitingFor::EffectZoneChoice { player, cards, .. } => {
            assert_eq!(*player, P0);
            assert_eq!(cards.len(), offered.len(), "{cards:?}");
            assert!(
                offered.iter().all(|card| cards.contains(card)),
                "{offered:?} are offered: {cards:?}"
            );
        }
        other => panic!("expected the card choice, got {other:?}"),
    }
    act(
        runner,
        GameAction::SelectCards { cards: vec![card] },
        events,
    );
}

/// CR 903.9b: P0 is asked where the commander goes and answers `wanted`.
fn send_commander(runner: &mut GameRunner, wanted: &str, events: &mut Vec<GameEvent>) {
    let index = match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice {
            player, candidates, ..
        } => {
            assert_eq!(*player, P0);
            let position = |text: &str| {
                candidates
                    .iter()
                    .position(|c| c.description.to_ascii_lowercase().contains(text))
                    .unwrap_or_else(|| panic!("no {text:?} option: {candidates:?}"))
            };
            for (option, _) in DESTINATIONS {
                position(option);
            }
            position(wanted)
        }
        other => panic!("expected the commander's choice, got {other:?}"),
    };
    act(runner, GameAction::ChooseReplacement { index }, events);
}

/// P0 is asked whether the card enters as a copy.
fn decide_copy(runner: &mut GameRunner, accept: bool, events: &mut Vec<GameEvent>) {
    match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice { player, kind, .. } => {
            assert_eq!(*player, P0);
            assert_eq!(*kind, ReplacementChoiceKind::OptionalBranch);
        }
        other => panic!("expected the enter-as-a-copy question, got {other:?}"),
    }
    act(
        runner,
        GameAction::ChooseReplacement {
            index: usize::from(!accept),
        },
        events,
    );
}

/// P0 is asked what `entrant` copies and picks `original`.
fn copy(
    runner: &mut GameRunner,
    entrant: ObjectId,
    original: ObjectId,
    events: &mut Vec<GameEvent>,
) {
    match &runner.state().waiting_for {
        WaitingFor::CopyTargetChoice {
            player,
            source_id,
            valid_targets,
            ..
        } => {
            assert_eq!(*player, P0);
            assert_eq!(*source_id, entrant);
            assert!(valid_targets.contains(&original), "{valid_targets:?}");
        }
        other => panic!("expected the copy choice, got {other:?}"),
    }
    act(
        runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(original)),
        },
        events,
    );
}

fn draws(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event, GameEvent::CardDrawn { player_id, .. } if *player_id == P0))
        .count()
}

fn losses(events: &[GameEvent]) -> usize {
    events
        .iter()
        .filter(
            |event| matches!(event, GameEvent::PlayerLost { player_id, .. } if *player_id == P0),
        )
        .count()
}

/// Draws replaced by `source`.
fn replaced_draws(events: &[GameEvent], source: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::ReplacementApplied { source_id, event_type }
                    if *source_id == source && event_type == "Draw"
            )
        })
        .count()
}

/// Completed zone-move instructions of `source`.
fn completed_moves(events: &[GameEvent], source: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::EffectResolved { kind: EffectKind::ChangeZone, source_id, .. }
                    if *source_id == source
            )
        })
        .count()
}

/// Isamaru, Hound of Konda, P0's commander, in P0's graveyard.
fn add_isamaru_to_graveyard(scenario: &mut GameScenario, owner: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_graveyard(owner, "Isamaru, Hound of Konda", 2, 2)
        .as_legendary()
        .with_subtypes(vec!["Dog"])
        .commander()
        .with_mana_cost(cost(vec![ManaCostShard::White], 0))
        .id()
}

fn add_bears_to_graveyard(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .with_mana_cost(cost(vec![ManaCostShard::Green], 1))
        .id()
}

/// CR 903.9a: the commander's owner already chose to leave it in the graveyard.
fn leave_in_graveyard(runner: &mut GameRunner, commander: ObjectId) {
    runner
        .state_mut()
        .commander_declined_zone_return
        .insert(commander);
}

// --- Forbidden Crypt ----------------------------------------------------------

struct Crypt {
    runner: GameRunner,
    crypt: ObjectId,
    isamaru: Option<ObjectId>,
    bears: Option<ObjectId>,
    events: Vec<GameEvent>,
}

/// P0 controls Forbidden Crypt, has the given graveyard and a nonempty library,
/// and resolves the named draw spell until the first prompt.
fn crypt(spell: (&str, bool, &str, ManaCost), isamaru: bool, bears: bool) -> Crypt {
    let mut scenario = main_phase(FormatConfig::commander());
    let crypt = scenario
        .add_enchantment_from_oracle(P0, "Forbidden Crypt", FORBIDDEN_CRYPT)
        .id();
    let (name, instant, text, mana_cost) = spell;
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, instant, text)
        .with_mana_cost(mana_cost)
        .id();
    add_lands(&mut scenario, ManaColor::Blue, 3);
    scenario.with_library_top(P0, &["Library A", "Library B", "Library C"]);
    let isamaru = isamaru.then(|| add_isamaru_to_graveyard(&mut scenario, P0));
    let bears = bears.then(|| add_bears_to_graveyard(&mut scenario));
    let mut runner = scenario.build();
    if let Some(isamaru) = isamaru {
        leave_in_graveyard(&mut runner, isamaru);
    }
    let mut events = Vec::new();
    cast(&mut runner, spell, &mut events);
    resolve(&mut runner, &mut events);
    Crypt {
        runner,
        crypt,
        isamaru,
        bears,
        events,
    }
}

fn mists() -> (&'static str, bool, &'static str, ManaCost) {
    (
        "Reach Through Mists",
        true,
        REACH_THROUGH_MISTS,
        cost(vec![ManaCostShard::Blue], 0),
    )
}

fn divination() -> (&'static str, bool, &'static str, ManaCost) {
    (
        "Divination",
        false,
        DIVINATION,
        cost(vec![ManaCostShard::Blue], 2),
    )
}

fn catalog() -> (&'static str, bool, &'static str, ManaCost) {
    ("Catalog", true, CATALOG, cost(vec![ManaCostShard::Blue], 2))
}

impl Crypt {
    /// The spell finished, P0 is still in the game, and no card was drawn.
    fn assert_survived(&self, replaced: usize) {
        assert_done(&self.runner, P0);
        assert_eq!(replaced_draws(&self.events, self.crypt), replaced);
        assert_eq!(draws(&self.events), 0);
        assert_eq!(losses(&self.events), 0);
        assert!(!eliminated(&self.runner, P0));
    }
}

/// CR 118.12: "if you can't" asks whether the return was started, so P0 stays in
/// the game wherever the commander's owner sends it.
#[test]
fn forbidden_crypt_returns_a_lone_commander_without_losing() {
    for (wanted, destination) in DESTINATIONS {
        let mut game = crypt(mists(), true, false);
        send_commander(&mut game.runner, wanted, &mut game.events);
        resolve(&mut game.runner, &mut game.events);
        game.assert_survived(1);
        assert_eq!(zone(&game.runner, game.isamaru.unwrap()), destination);
    }
}

#[test]
fn forbidden_crypt_returns_a_chosen_commander_without_losing() {
    for (wanted, destination) in DESTINATIONS {
        let mut game = crypt(mists(), true, true);
        let (isamaru, bears) = (game.isamaru.unwrap(), game.bears.unwrap());
        choose_card(
            &mut game.runner,
            &[isamaru, bears],
            isamaru,
            &mut game.events,
        );
        send_commander(&mut game.runner, wanted, &mut game.events);
        resolve(&mut game.runner, &mut game.events);
        game.assert_survived(1);
        assert_eq!(zone(&game.runner, isamaru), destination);
        assert_eq!(zone(&game.runner, bears), Zone::Graveyard);
    }
}

#[test]
fn forbidden_crypt_returns_a_lone_card_without_a_prompt() {
    let game = crypt(mists(), false, true);
    game.assert_survived(1);
    assert_eq!(zone(&game.runner, game.bears.unwrap()), Zone::Hand);
}

/// The ruling: with no card to choose, P0 loses. The other two play on.
#[test]
fn forbidden_crypt_loses_with_an_empty_graveyard() {
    let game = crypt(mists(), false, false);
    assert_eq!(replaced_draws(&game.events, game.crypt), 1);
    assert_eq!(losses(&game.events), 1);
    assert!(eliminated(&game.runner, P0));
    assert!(!eliminated(&game.runner, P1) && !eliminated(&game.runner, P2));
    assert_done(&game.runner, P1);
}

/// The first draw returns the lone commander; the second finds no card.
#[test]
fn forbidden_crypt_loses_only_at_the_draw_that_returns_nothing() {
    let mut game = crypt(divination(), true, false);
    assert_eq!(losses(&game.events), 0);
    send_commander(&mut game.runner, "hand", &mut game.events);
    resolve(&mut game.runner, &mut game.events);

    let lost_at = game
        .events
        .iter()
        .position(
            |event| matches!(event, GameEvent::PlayerLost { player_id, .. } if *player_id == P0),
        )
        .expect("the second draw returns nothing");
    let isamaru = game.isamaru.unwrap();
    assert!(game.events[..lost_at].iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged { object_id, to: Zone::Hand, .. } if *object_id == isamaru
    )));
    assert_eq!(
        replaced_draws(&game.events[..lost_at], game.crypt),
        2,
        "both draws were replaced before the loss"
    );
    assert!(eliminated(&game.runner, P0));
    assert_done(&game.runner, P1);
}

/// The second draw's lone card is the commander, so it asks where it goes.
#[test]
fn forbidden_crypt_returns_a_commander_left_for_the_second_draw() {
    let mut game = crypt(divination(), true, true);
    let (isamaru, bears) = (game.isamaru.unwrap(), game.bears.unwrap());
    choose_card(&mut game.runner, &[isamaru, bears], bears, &mut game.events);
    send_commander(&mut game.runner, "hand", &mut game.events);
    resolve(&mut game.runner, &mut game.events);
    game.assert_survived(2);
    assert_eq!(zone(&game.runner, isamaru), Zone::Hand);
    assert_eq!(zone(&game.runner, bears), Zone::Hand);
}

/// CR 614.11a: both replaced draws finish before "then discard a card", whichever
/// of them pauses for the commander's owner.
#[test]
fn forbidden_crypt_returns_both_cards_before_a_later_discard() {
    for commander_first in [true, false] {
        let mut game = crypt(catalog(), true, true);
        let (isamaru, bears) = (game.isamaru.unwrap(), game.bears.unwrap());
        let first = if commander_first { isamaru } else { bears };
        choose_card(&mut game.runner, &[isamaru, bears], first, &mut game.events);
        send_commander(&mut game.runner, "hand", &mut game.events);
        match &game.runner.state().waiting_for {
            WaitingFor::DiscardChoice {
                player,
                count,
                cards,
                ..
            } => {
                assert_eq!((*player, *count, cards.len()), (P0, 1, 2));
                assert!(cards.contains(&isamaru) && cards.contains(&bears));
            }
            other => panic!("expected the discard, got {other:?}"),
        }
        act(
            &mut game.runner,
            GameAction::SelectCards { cards: vec![bears] },
            &mut game.events,
        );
        resolve(&mut game.runner, &mut game.events);
        game.assert_survived(2);
        assert_eq!(zone(&game.runner, isamaru), Zone::Hand);
        assert_eq!(zone(&game.runner, bears), Zone::Exile);
    }
}

/// CR 614.11a: the second draw finds no card, and P0 loses before discarding.
#[test]
fn forbidden_crypt_loses_before_a_later_discard() {
    let mut game = crypt(catalog(), true, false);
    send_commander(&mut game.runner, "hand", &mut game.events);
    resolve(&mut game.runner, &mut game.events);
    assert_eq!(replaced_draws(&game.events, game.crypt), 2);
    assert!(!game
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::Discarded { .. })));
    assert!(eliminated(&game.runner, P0));
    assert_done(&game.runner, P1);
}

/// CR 800.4a: P0 concedes while asked about the first draw's return. Nothing of the
/// spell or its draws is left, and the other two play on.
#[test]
fn forbidden_crypt_leaves_nothing_behind_when_its_drawer_concedes() {
    for bears in [false, true] {
        let mut game = crypt(divination(), true, bears);
        if let Some(bears) = game.bears {
            let isamaru = game.isamaru.unwrap();
            choose_card(
                &mut game.runner,
                &[isamaru, bears],
                isamaru,
                &mut game.events,
            );
        }
        assert!(matches!(
            game.runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ));
        act(
            &mut game.runner,
            GameAction::Concede { player_id: P0 },
            &mut game.events,
        );
        assert!(eliminated(&game.runner, P0));
        assert!(!eliminated(&game.runner, P1) && !eliminated(&game.runner, P2));
        assert_done(&game.runner, P1);
    }
}

/// CR 800.4a + CR 121.6b: Notion Thief gives P1 the first card of P0's Divination, and
/// P1's Forbidden Crypt asks about P1's commander. P1 concedes; P0 draws the second.
#[test]
fn a_draw_survives_the_concession_of_the_player_its_first_card_went_to() {
    let mut scenario = main_phase(FormatConfig::commander());
    scenario
        .add_creature(P1, "Notion Thief", 3, 1)
        .with_subtypes(vec!["Human", "Rogue"])
        .from_oracle_text_with_keywords(&["flash"], NOTION_THIEF);
    scenario.add_enchantment_from_oracle(P1, "Forbidden Crypt", FORBIDDEN_CRYPT);
    let (name, instant, text, mana_cost) = divination();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, instant, text)
        .with_mana_cost(mana_cost)
        .id();
    add_lands(&mut scenario, ManaColor::Blue, 3);
    scenario.with_library_top(P0, &["Library A", "Library B"]);
    scenario.with_library_top(P1, &["Library C", "Library D"]);
    let isamaru = add_isamaru_to_graveyard(&mut scenario, P1);
    let mut runner = scenario.build();
    leave_in_graveyard(&mut runner, isamaru);
    let mut events = Vec::new();
    cast(&mut runner, spell, &mut events);
    resolve(&mut runner, &mut events);
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P1, .. }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    act(
        &mut runner,
        GameAction::Concede { player_id: P1 },
        &mut events,
    );
    resolve(&mut runner, &mut events);
    assert!(eliminated(&runner, P1));
    assert_done(&runner, P0);
    assert_eq!(runner.state().players[0].hand.len(), 1, "the second card");
    assert_eq!(zone(&runner, spell), Zone::Graveyard);
}

// --- Roots of Wisdom ------------------------------------------------------------

/// P0 casts Roots of Wisdom, milling three nonland, non-Elf cards from a library
/// of four, and resolves it until the first prompt. Returns the runner, Ezuri (P0's
/// commander) and a Forest, where the graveyard starts with them.
fn roots(
    ezuri: bool,
    forest: bool,
) -> (
    GameRunner,
    Option<ObjectId>,
    Option<ObjectId>,
    Vec<GameEvent>,
) {
    let mut scenario = main_phase(FormatConfig::commander());
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Roots of Wisdom", false, ROOTS_OF_WISDOM)
        .with_mana_cost(cost(vec![ManaCostShard::Green], 1))
        .id();
    add_lands(&mut scenario, ManaColor::Green, 2);
    scenario.add_creature_to_library_top(P0, "Craw Wurm", 6, 4);
    let milled = [
        scenario
            .add_creature_to_library_top(P0, "Hill Giant", 3, 3)
            .id(),
        scenario
            .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
            .id(),
        scenario
            .add_creature_to_library_top(P0, "Earth Elemental", 4, 5)
            .id(),
    ];
    let ezuri = ezuri.then(|| {
        scenario
            .add_creature_to_graveyard(P0, "Ezuri, Renegade Leader", 2, 2)
            .as_legendary()
            .with_subtypes(vec!["Elf", "Warrior"])
            .from_oracle_text(EZURI)
            .commander()
            .with_mana_cost(cost(vec![ManaCostShard::Green, ManaCostShard::Green], 1))
            .id()
    });
    let forest = forest.then(|| {
        scenario
            .add_land_to_graveyard(P0, "Forest")
            .as_basic()
            .with_subtypes(vec!["Forest"])
            .id()
    });
    let mut runner = scenario.build();
    if let Some(ezuri) = ezuri {
        leave_in_graveyard(&mut runner, ezuri);
    }
    let mut events = Vec::new();
    cast(&mut runner, spell, &mut events);
    resolve(&mut runner, &mut events);
    for card in milled {
        assert_eq!(zone(&runner, card), Zone::Graveyard, "three cards milled");
    }
    (runner, ezuri, forest, events)
}

#[test]
fn roots_of_wisdom_draws_nothing_after_returning_a_lone_commander() {
    for (wanted, destination) in DESTINATIONS {
        let (mut runner, ezuri, _, mut events) = roots(true, false);
        send_commander(&mut runner, wanted, &mut events);
        resolve(&mut runner, &mut events);
        assert_done(&runner, P0);
        assert_eq!(zone(&runner, ezuri.unwrap()), destination);
        assert_eq!(draws(&events), 0, "{wanted}");
    }
}

#[test]
fn roots_of_wisdom_draws_when_there_is_no_card_to_return() {
    let (runner, _, _, events) = roots(false, false);
    assert_done(&runner, P0);
    assert_eq!(draws(&events), 1);
}

#[test]
fn roots_of_wisdom_draws_nothing_after_returning_a_chosen_commander() {
    let (mut runner, ezuri, forest, mut events) = roots(true, true);
    let (ezuri, forest) = (ezuri.unwrap(), forest.unwrap());
    choose_card(&mut runner, &[ezuri, forest], ezuri, &mut events);
    send_commander(&mut runner, "hand", &mut events);
    resolve(&mut runner, &mut events);
    assert_done(&runner, P0);
    assert_eq!(zone(&runner, ezuri), Zone::Hand);
    assert_eq!(zone(&runner, forest), Zone::Graveyard);
    assert_eq!(draws(&events), 0);
}

// --- Inventive Iteration --------------------------------------------------------

/// P0's Inventive Iteration has one lore counter as the draw step ends. Reaching
/// the main phase adds the second, and chapter II resolves until the first prompt.
fn iteration(
    karn: bool,
    bonesplitter: bool,
) -> (
    GameRunner,
    Option<ObjectId>,
    Option<ObjectId>,
    Vec<GameEvent>,
) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 3, 42);
    scenario.at_phase(Phase::Draw);
    let saga = scenario
        .add_creature(P0, "Inventive Iteration", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(INVENTIVE_ITERATION)
        .id();
    scenario.with_counter(saga, CounterType::Lore, 1);
    scenario.with_library_top(P0, &["Library A", "Library B"]);
    let karn = karn.then(|| {
        scenario
            .add_creature_to_graveyard(P0, "Karn, Silver Golem", 4, 4)
            .as_artifact_creature()
            .as_legendary()
            .with_subtypes(vec!["Golem"])
            .from_oracle_text(KARN)
            .commander()
            .with_mana_cost(cost(vec![], 5))
            .id()
    });
    let bonesplitter = bonesplitter.then(|| {
        scenario
            .add_artifact_to_graveyard(P0, "Bonesplitter")
            .with_subtypes(vec!["Equipment"])
            .from_oracle_text(BONESPLITTER)
            .id()
    });
    let mut runner = scenario.build();
    if let Some(karn) = karn {
        leave_in_graveyard(&mut runner, karn);
    }
    let mut events = Vec::new();
    pass_until_triggered(&mut runner, &mut events);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    resolve(&mut runner, &mut events);
    assert_eq!(
        runner.state().objects[&saga]
            .counters(Reader::Outside)
            .get(&CounterType::Lore)
            .copied(),
        Some(2),
        "chapter II"
    );
    (runner, karn, bonesplitter, events)
}

#[test]
fn inventive_iteration_draws_nothing_after_returning_a_lone_commander() {
    for (wanted, destination) in DESTINATIONS {
        let (mut runner, karn, _, mut events) = iteration(true, false);
        send_commander(&mut runner, wanted, &mut events);
        resolve(&mut runner, &mut events);
        assert_done(&runner, P0);
        assert_eq!(zone(&runner, karn.unwrap()), destination);
        assert_eq!(draws(&events), 0, "{wanted}");
    }
}

#[test]
fn inventive_iteration_draws_when_there_is_no_artifact_card() {
    let (runner, _, _, events) = iteration(false, false);
    assert_done(&runner, P0);
    assert_eq!(draws(&events), 1);
}

#[test]
fn inventive_iteration_draws_nothing_after_returning_a_chosen_commander() {
    let (mut runner, karn, bonesplitter, mut events) = iteration(true, true);
    let (karn, bonesplitter) = (karn.unwrap(), bonesplitter.unwrap());
    choose_card(&mut runner, &[karn, bonesplitter], karn, &mut events);
    send_commander(&mut runner, "hand", &mut events);
    resolve(&mut runner, &mut events);
    assert_done(&runner, P0);
    assert_eq!(zone(&runner, karn), Zone::Hand);
    assert_eq!(zone(&runner, bonesplitter), Zone::Graveyard);
    assert_eq!(draws(&events), 0);
}

// --- Out of the Tombs -----------------------------------------------------------

struct Tombs {
    runner: GameRunner,
    tombs: ObjectId,
    clone: ObjectId,
    giant: Option<ObjectId>,
    warden: ObjectId,
    events: Vec<GameEvent>,
}

/// P0 controls Out of the Tombs with an empty library and Clone in the graveyard,
/// and resolves Reach Through Mists until the first prompt. P1 has Soul Warden.
fn tombs(giant: bool) -> Tombs {
    let mut scenario = main_phase(FormatConfig::standard());
    let tombs = scenario
        .add_enchantment_from_oracle(P0, "Out of the Tombs", OUT_OF_THE_TOMBS)
        .id();
    let (name, instant, text, mana_cost) = mists();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, instant, text)
        .with_mana_cost(mana_cost)
        .id();
    add_lands(&mut scenario, ManaColor::Blue, 1);
    let clone = scenario
        .add_creature_to_graveyard(P0, "Clone", 0, 0)
        .with_subtypes(vec!["Shapeshifter"])
        .from_oracle_text(CLONE)
        .with_mana_cost(cost(vec![ManaCostShard::Blue], 3))
        .id();
    let giant = giant.then(|| {
        scenario
            .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
            .id()
    });
    let warden = scenario
        .add_creature_from_oracle(P1, "Soul Warden", 1, 1, SOUL_WARDEN)
        .id();
    let mut runner = scenario.build();
    assert!(runner.state().players[0].library.is_empty());
    let mut events = Vec::new();
    cast(&mut runner, spell, &mut events);
    resolve(&mut runner, &mut events);
    Tombs {
        runner,
        tombs,
        clone,
        giant,
        warden,
        events,
    }
}

impl Tombs {
    fn copy_warden(&mut self) {
        decide_copy(&mut self.runner, true, &mut self.events);
        copy(&mut self.runner, self.clone, self.warden, &mut self.events);
        resolve(&mut self.runner, &mut self.events);
        self.assert_survived();
        assert_eq!(zone(&self.runner, self.clone), Zone::Battlefield);
        assert_eq!(self.runner.state().objects[&self.clone].name, "Soul Warden");
    }

    fn assert_survived(&self) {
        assert_done(&self.runner, P0);
        assert_eq!(replaced_draws(&self.events, self.tombs), 1);
        assert_eq!(losses(&self.events), 0);
        assert!(!eliminated(&self.runner, P0));
    }
}

#[test]
fn out_of_the_tombs_returns_a_lone_clone_without_losing() {
    tombs(false).copy_warden();
}

#[test]
fn out_of_the_tombs_returns_a_chosen_clone_without_losing() {
    let mut game = tombs(true);
    let (clone, giant) = (game.clone, game.giant.unwrap());
    choose_card(&mut game.runner, &[clone, giant], clone, &mut game.events);
    game.copy_warden();
    assert_eq!(zone(&game.runner, giant), Zone::Graveyard);
}

/// Clone's ruling: declined, it enters as a 0/0 and dies. It was still returned.
#[test]
fn out_of_the_tombs_counts_a_clone_that_copies_nothing() {
    let mut game = tombs(false);
    decide_copy(&mut game.runner, false, &mut game.events);
    resolve(&mut game.runner, &mut game.events);
    game.assert_survived();
    let clone = game.clone;
    assert!(game.events.iter().any(|event| matches!(
        event,
        GameEvent::ZoneChanged { object_id, to: Zone::Battlefield, .. } if *object_id == clone
    )));
    assert_eq!(zone(&game.runner, clone), Zone::Graveyard);
}

// --- Spelunking -----------------------------------------------------------------

/// P0 casts Spelunking with `hand` as its land cards, draws Grizzly Bears, and
/// answers the "you may" with `accept`. Returns P1's Forest card in the graveyard.
fn spelunking(
    hand: &[(&str, &[&str], &str)],
    accept: bool,
) -> (GameRunner, Vec<ObjectId>, ObjectId, Vec<GameEvent>) {
    let mut scenario = main_phase(FormatConfig::standard());
    let spell = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Spelunking", SPELUNKING)
        .with_mana_cost(cost(vec![ManaCostShard::Green], 2))
        .id();
    add_lands(&mut scenario, ManaColor::Green, 3);
    let lands = hand
        .iter()
        .map(|(name, subtypes, text)| {
            scenario
                .add_land_to_hand(P0, name)
                .with_subtypes(subtypes.to_vec())
                .from_oracle_text(text)
                .id()
        })
        .collect();
    scenario.with_library_top(P0, &["Library A"]);
    let bears = scenario
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .id();
    let forest = scenario
        .add_land_to_graveyard(P1, "Forest")
        .as_basic()
        .with_subtypes(vec!["Forest"])
        .id();
    let mut runner = scenario.build();
    let mut events = Vec::new();
    cast(&mut runner, spell, &mut events);
    resolve(&mut runner, &mut events);
    assert_eq!(zone(&runner, bears), Zone::Hand, "drew the Bears");
    decide(&mut runner, accept, &mut events);
    (runner, lands, forest, events)
}

/// The prompts `land` raised as it entered.
#[derive(Debug, Default, PartialEq, Eq)]
struct EntryPrompts {
    /// CR 616.1e: which entry effect applies first.
    order: usize,
    /// The land's own "you may".
    optional: usize,
}

/// Answers `land`'s entry prompts: `accept` its own "you may", copying `original`,
/// and apply its own effect first when `land_first`, else Spelunking's.
fn enter_land(
    runner: &mut GameRunner,
    land: &str,
    accept: bool,
    original: ObjectId,
    land_first: bool,
    events: &mut Vec<GameEvent>,
) -> EntryPrompts {
    let mut prompts = EntryPrompts::default();
    for _ in 0..6 {
        match runner.state().waiting_for.clone() {
            WaitingFor::ReplacementChoice {
                player,
                kind: ReplacementChoiceKind::OptionalBranch,
                ..
            } => {
                assert_eq!(player, P0);
                prompts.optional += 1;
                let index = usize::from(!accept);
                act(runner, GameAction::ChooseReplacement { index }, events);
            }
            WaitingFor::ReplacementChoice {
                player,
                kind: ReplacementChoiceKind::Order,
                candidates,
                ..
            } => {
                assert_eq!(player, P0);
                prompts.order += 1;
                let first = if land_first { land } else { "Spelunking" };
                let index = candidates
                    .iter()
                    .position(|candidate| candidate.source_name == first)
                    .unwrap_or_else(|| panic!("{first} is offered: {candidates:?}"));
                act(runner, GameAction::ChooseReplacement { index }, events);
            }
            WaitingFor::CopyTargetChoice { source_id, .. } => {
                assert!(accept);
                copy(runner, source_id, original, events);
            }
            _ => return prompts,
        }
    }
    panic!("{land} never finished entering");
}

const COURTYARD: (&str, &[&str], &str) = ("Hidden Courtyard", &["Cave"], HIDDEN_COURTYARD);

/// The copy keeps "it's a Cave in addition to its other types".
#[test]
fn spelunking_gains_life_for_a_lone_cave_that_copies_a_forest() {
    let (mut runner, lands, forest, mut events) =
        spelunking(&[("Echoing Deeps", &["Cave"], ECHOING_DEEPS)], true);
    let prompts = enter_land(
        &mut runner,
        "Echoing Deeps",
        true,
        forest,
        true,
        &mut events,
    );
    assert_eq!(prompts.optional, 1, "{prompts:?}");
    resolve(&mut runner, &mut events);
    assert_done(&runner, P0);
    let land = &runner.state().objects[&lands[0]];
    assert_eq!(land.zone, Zone::Battlefield);
    assert_eq!(land.name, "Forest");
    for subtype in ["Forest", "Cave"] {
        assert!(
            land.card_types.subtypes.iter().any(|s| s == subtype),
            "{:?}",
            land.card_types.subtypes
        );
    }
    assert_eq!(runner.life(P0), 24);
}

/// CR 616.1f: the entry effect applied last decides whether the Cave is tapped.
#[test]
fn spelunking_gains_life_for_a_lone_cave_with_ordered_entry_effects() {
    for courtyard_first in [true, false] {
        let (mut runner, lands, forest, mut events) = spelunking(&[COURTYARD], true);
        let prompts = enter_land(
            &mut runner,
            "Hidden Courtyard",
            false,
            forest,
            courtyard_first,
            &mut events,
        );
        assert_eq!(
            prompts,
            EntryPrompts {
                order: 1,
                optional: 0
            }
        );
        resolve(&mut runner, &mut events);
        assert_done(&runner, P0);
        let land = &runner.state().objects[&lands[0]];
        assert_eq!(land.zone, Zone::Battlefield);
        assert_eq!(land.tapped, !courtyard_first);
        assert_eq!(runner.life(P0), 24);
    }
}

#[test]
fn spelunking_gains_life_for_a_chosen_cave() {
    let (mut runner, lands, forest, mut events) = spelunking(
        &[COURTYARD, ("Forest", &["Forest"], "({T}: Add {G}.)")],
        true,
    );
    choose_card(&mut runner, &lands, lands[0], &mut events);
    let prompts = enter_land(
        &mut runner,
        "Hidden Courtyard",
        false,
        forest,
        true,
        &mut events,
    );
    assert_eq!(
        prompts,
        EntryPrompts {
            order: 1,
            optional: 0
        }
    );
    resolve(&mut runner, &mut events);
    assert_done(&runner, P0);
    assert_eq!(zone(&runner, lands[0]), Zone::Battlefield);
    assert_eq!(zone(&runner, lands[1]), Zone::Hand);
    assert_eq!(runner.life(P0), 24);
}

#[test]
fn spelunking_gains_no_life_for_a_declined_cave() {
    let (mut runner, lands, _, mut events) = spelunking(&[COURTYARD], false);
    resolve(&mut runner, &mut events);
    assert_done(&runner, P0);
    assert_eq!(zone(&runner, lands[0]), Zone::Hand);
    assert_eq!(runner.life(P0), 20);
}

#[test]
fn spelunking_gains_no_life_for_a_land_that_is_not_a_cave() {
    let (mut runner, lands, forest, mut events) = spelunking(
        &[("Stomping Ground", &["Mountain", "Forest"], STOMPING_GROUND)],
        true,
    );
    let prompts = enter_land(
        &mut runner,
        "Stomping Ground",
        false,
        forest,
        true,
        &mut events,
    );
    assert_eq!(prompts.optional, 1, "{prompts:?}");
    resolve(&mut runner, &mut events);
    assert_done(&runner, P0);
    assert_eq!(zone(&runner, lands[0]), Zone::Battlefield);
    assert_eq!(runner.life(P0), 20, "no life paid and none gained");
}

// --- Howlpack Piper ---------------------------------------------------------------

/// "If it's a Wolf": the lone Clone is judged as the creature it entered as.
#[test]
fn howlpack_piper_untaps_when_a_lone_clone_enters_as_a_wolf() {
    for wolf in [true, false] {
        let mut scenario = main_phase(FormatConfig::standard());
        let piper = scenario
            .add_creature(P0, "Howlpack Piper", 2, 2)
            .with_subtypes(vec!["Human", "Werewolf"])
            .from_oracle_text_with_keywords(&["Daybound"], HOWLPACK_PIPER)
            .id();
        add_lands(&mut scenario, ManaColor::Green, 2);
        let clone = scenario
            .add_creature_to_hand(P0, "Clone", 0, 0)
            .with_subtypes(vec!["Shapeshifter"])
            .from_oracle_text(CLONE)
            .id();
        let young_wolf = scenario
            .add_creature(P1, "Young Wolf", 1, 1)
            .with_subtypes(vec!["Wolf"])
            .from_oracle_text_with_keywords(&["Undying"], YOUNG_WOLF)
            .id();
        let giant = scenario
            .add_creature(P1, "Hill Giant", 3, 3)
            .with_subtypes(vec!["Giant"])
            .id();
        let (original, name) = if wolf {
            (young_wolf, "Young Wolf")
        } else {
            (giant, "Hill Giant")
        };
        let mut runner = scenario.build();
        let mut events = Vec::new();
        activate(&mut runner, piper, &mut events);
        assert!(runner.state().objects[&piper].tapped, "{{T}} was paid");
        resolve(&mut runner, &mut events);
        decide(&mut runner, true, &mut events);
        decide_copy(&mut runner, true, &mut events);
        copy(&mut runner, clone, original, &mut events);
        resolve(&mut runner, &mut events);
        assert_done(&runner, P0);
        assert_eq!(zone(&runner, clone), Zone::Battlefield);
        assert_eq!(runner.state().objects[&clone].name, name);
        assert_eq!(runner.state().objects[&piper].tapped, !wolf, "{name}");
    }
}

// --- The Invincible Iron Man --------------------------------------------------------

/// "Attach it" reaches Masterwork of Ingenuity, the lone artifact card or chosen.
#[test]
fn invincible_iron_man_attaches_a_masterwork_that_copied_an_equipment() {
    for chosen in [false, true] {
        let mut scenario = main_phase(FormatConfig::standard());
        let iron_man = scenario
            .add_creature(P0, "The Invincible Iron Man", 5, 5)
            .as_artifact_creature()
            .as_legendary()
            .with_subtypes(vec!["Human", "Hero"])
            .from_oracle_text_with_keywords(&["Flying", "Haste"], INVINCIBLE_IRON_MAN)
            .id();
        let masterwork = scenario
            .add_artifact_to_hand_from_oracle(
                P0,
                "Masterwork of Ingenuity",
                MASTERWORK_OF_INGENUITY,
            )
            .with_subtypes(vec!["Equipment"])
            .id();
        let ornithopter = chosen.then(|| {
            scenario
                .add_creature_to_hand(P0, "Ornithopter", 0, 2)
                .as_artifact_creature()
                .from_oracle_text_with_keywords(&["Flying"], "Flying")
                .id()
        });
        let bonesplitter = scenario
            .add_artifact_from_oracle(P1, "Bonesplitter", BONESPLITTER)
            .with_subtypes(vec!["Equipment"])
            .id();
        let mut runner = scenario.build();
        let mut events = Vec::new();
        pass_until_triggered(&mut runner, &mut events);
        resolve(&mut runner, &mut events);
        decide(&mut runner, true, &mut events);
        if let Some(ornithopter) = ornithopter {
            choose_card(
                &mut runner,
                &[masterwork, ornithopter],
                masterwork,
                &mut events,
            );
        }
        decide_copy(&mut runner, true, &mut events);
        copy(&mut runner, masterwork, bonesplitter, &mut events);
        resolve(&mut runner, &mut events);
        assert_done(&runner, P0);
        assert_eq!(runner.state().phase, Phase::BeginCombat);
        let entered = &runner.state().objects[&masterwork];
        assert_eq!(entered.zone, Zone::Battlefield);
        assert_eq!(entered.name, "Bonesplitter");
        assert_eq!(
            entered.attached_to,
            Some(AttachTarget::Object(iron_man)),
            "chosen: {chosen}"
        );
    }
}

// --- Random picks and moves with no follow-up check ---------------------------------

#[test]
fn ghoulraiser_completes_once_after_a_random_commander_is_sent() {
    for (wanted, destination) in DESTINATIONS {
        let mut scenario = main_phase(FormatConfig::commander());
        let ghoulraiser = scenario
            .add_creature_to_hand(P0, "Ghoulraiser", 2, 2)
            .with_subtypes(vec!["Zombie"])
            .from_oracle_text(GHOULRAISER)
            .with_mana_cost(cost(vec![ManaCostShard::Black, ManaCostShard::Black], 1))
            .id();
        add_lands(&mut scenario, ManaColor::Black, 3);
        let wilhelt = scenario
            .add_creature_to_graveyard(P0, "Wilhelt, the Rotcleaver", 3, 3)
            .as_legendary()
            .with_subtypes(vec!["Zombie", "Warrior"])
            .from_oracle_text(WILHELT)
            .commander()
            .id();
        let mut runner = scenario.build();
        leave_in_graveyard(&mut runner, wilhelt);
        let mut events = Vec::new();
        cast(&mut runner, ghoulraiser, &mut events);
        resolve(&mut runner, &mut events);
        assert_eq!(completed_moves(&events, ghoulraiser), 0);
        send_commander(&mut runner, wanted, &mut events);
        resolve(&mut runner, &mut events);
        assert_done(&runner, P0);
        assert_eq!(zone(&runner, wilhelt), destination);
        assert_eq!(completed_moves(&events, ghoulraiser), 1, "{wanted}");
    }
}

/// "Then you lose 3 life" follows whichever zone the commander goes to.
#[test]
fn netherborn_altar_completes_once_after_its_commander_is_sent() {
    for (wanted, destination) in DESTINATIONS {
        let mut scenario = main_phase(FormatConfig::commander());
        let altar = scenario
            .add_artifact_from_oracle(P0, "Netherborn Altar", NETHERBORN_ALTAR)
            .id();
        let isamaru = scenario
            .add_creature(P0, "Isamaru, Hound of Konda", 2, 2)
            .as_legendary()
            .with_subtypes(vec!["Dog"])
            .id();
        scenario.with_commander(isamaru);
        let mut runner = scenario.build();
        let mut events = Vec::new();
        activate(&mut runner, altar, &mut events);
        resolve(&mut runner, &mut events);
        send_commander(&mut runner, wanted, &mut events);
        resolve(&mut runner, &mut events);
        assert_done(&runner, P0);
        assert_eq!(zone(&runner, isamaru), destination);
        assert_eq!(runner.life(P0), 37, "{wanted}");
        assert_eq!(completed_moves(&events, altar), 1, "{wanted}");
    }
}

// --- Ilharg, the Raze-Boar -----------------------------------------------------------

/// CR 508.4: P0 chooses what the lone Denry Klin attacks once its counter choice is
/// made, and Ilharg's return names it.
#[test]
fn ilharg_seats_a_lone_creature_that_asked_a_question_as_it_entered() {
    let mut scenario = main_phase(FormatConfig::standard());
    let ilharg = scenario
        .add_creature(P0, "Ilharg, the Raze-Boar", 6, 6)
        .as_legendary()
        .with_subtypes(vec!["Boar", "God"])
        .from_oracle_text_with_keywords(&["Trample"], ILHARG)
        .id();
    let denry = scenario
        .add_creature_to_hand(P0, "Denry Klin, Editor in Chief", 2, 2)
        .as_legendary()
        .with_subtypes(vec!["Cat", "Advisor"])
        .from_oracle_text(DENRY_KLIN)
        .id();
    let mut runner = scenario.build();
    let mut events = Vec::new();
    runner.advance_to_combat();
    events.extend(
        runner
            .declare_attackers(&[(ilharg, AttackTarget::Player(P1))])
            .expect("Ilharg attacks P1")
            .events,
    );
    resolve(&mut runner, &mut events);
    decide(&mut runner, true, &mut events);
    match &runner.state().waiting_for {
        WaitingFor::ChooseOneOfBranch { player, .. } => assert_eq!(*player, P0),
        other => panic!("expected Denry Klin's counter choice, got {other:?}"),
    }
    act(
        &mut runner,
        GameAction::ChooseBranch { index: 0 },
        &mut events,
    );
    match &runner.state().waiting_for {
        WaitingFor::EntryAttackTargetChoice {
            player,
            object_id,
            valid_targets,
            ..
        } => {
            assert_eq!((*player, *object_id), (P0, denry));
            assert!(valid_targets.contains(&AttackTarget::Player(P2)));
        }
        other => panic!("expected what Denry Klin attacks, got {other:?}"),
    }
    act(
        &mut runner,
        GameAction::ChooseEntryAttackTarget {
            target: AttackTarget::Player(P2),
        },
        &mut events,
    );
    resolve(&mut runner, &mut events);
    assert_done(&runner, P0);
    let state = runner.state();
    assert_eq!(state.phase, Phase::DeclareAttackers);
    assert!(state.objects[&denry].tapped);
    assert!(
        state.objects[&denry]
            .counters(Reader::Outside)
            .contains_key(&CounterType::Plus1Plus1),
        "the chosen counter"
    );
    let attacks: Vec<_> = state
        .combat
        .as_ref()
        .expect("combat")
        .attackers
        .iter()
        .filter(|attacker| attacker.object_id == denry)
        .map(|attacker| attacker.attack_target)
        .collect();
    assert_eq!(attacks, vec![AttackTarget::Player(P2)]);
    assert_eq!(completed_moves(&events, ilharg), 1);
    let returns: Vec<_> = state
        .delayed_triggers
        .iter()
        .filter(|delayed| delayed.source_id == ilharg)
        .map(|delayed| delayed.ability.targets.clone())
        .collect();
    assert_eq!(returns, vec![vec![TargetRef::Object(denry)]]);
}

// --- Lone Auras ------------------------------------------------------------------------

fn add_kodama(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Kodama of the East Tree", 6, 6)
        .as_legendary()
        .with_subtypes(vec!["Spirit"])
        .from_oracle_text_with_keywords(&["Reach", "Partner"], KODAMA)
        .id()
}

/// P0 casts the vanilla creature `spell`; Kodama's trigger puts `aura`, the only
/// card left in hand, onto the battlefield, and P0 has it enchant `host`.
fn kodama_puts_aura(
    runner: &mut GameRunner,
    spell: ObjectId,
    aura: ObjectId,
    host: ObjectId,
    events: &mut Vec<GameEvent>,
) {
    cast(runner, spell, events);
    resolve(runner, events);
    decide(runner, true, events);
    match &runner.state().waiting_for {
        WaitingFor::ReturnAsAuraTarget {
            player,
            returned_id,
            legal_targets,
            ..
        } => {
            assert_eq!((*player, *returned_id), (P0, aura));
            assert!(legal_targets.contains(&TargetRef::Object(host)));
        }
        other => panic!("expected what the Aura enchants, got {other:?}"),
    }
    act(
        runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(host)),
        },
        events,
    );
    resolve(runner, events);
    assert_done(runner, P0);
    assert_eq!(zone(runner, aura), Zone::Battlefield);
    assert_eq!(
        runner.state().objects[&aura].attached_to,
        Some(AttachTarget::Object(host))
    );
}

/// CR 303.4f + CR 603.6a: the Aura enters once, whatever its host question does.
#[test]
fn a_lone_aura_is_seen_entering_once_after_its_host_is_chosen() {
    let mut scenario = main_phase(FormatConfig::standard());
    let kodama = add_kodama(&mut scenario);
    scenario
        .add_creature(P0, "Eidolon of Blossoms", 2, 2)
        .as_enchantment()
        .as_creature()
        .with_subtypes(vec!["Spirit"])
        .from_oracle_text(EIDOLON_OF_BLOSSOMS);
    let bears = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .with_mana_cost(cost(vec![ManaCostShard::Green], 1))
        .id();
    let pacifism = scenario
        .add_creature_to_hand(P0, "Pacifism", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], PACIFISM)
        .with_mana_cost(cost(vec![ManaCostShard::White], 1))
        .id();
    add_lands(&mut scenario, ManaColor::Green, 2);
    scenario.with_library_top(P0, &["Library A", "Library B", "Library C"]);
    let mut runner = scenario.build();
    let mut events = Vec::new();
    kodama_puts_aura(&mut runner, bears, pacifism, bears, &mut events);
    assert_eq!(draws(&events), 1, "Eidolon of Blossoms triggers once");
    assert_eq!(completed_moves(&events, kodama), 1);
}

/// CR 603.4: "When this Aura enters, if enchanted permanent is a creature with the
/// greatest power" reads the creature chosen as the Aura entered.
#[test]
fn a_lone_aura_checks_the_creature_it_entered_enchanting() {
    for on_kodama in [true, false] {
        let mut scenario = main_phase(FormatConfig::standard());
        let kodama = add_kodama(&mut scenario);
        let giant = scenario
            .add_creature_to_hand(P0, "Hill Giant", 3, 3)
            .with_subtypes(vec!["Giant"])
            .with_mana_cost(cost(vec![ManaCostShard::Red], 3))
            .id();
        let wisdom = scenario
            .add_creature_to_hand(P0, "Historian's Wisdom", 0, 0)
            .as_enchantment()
            .with_subtypes(vec!["Aura"])
            .from_oracle_text_with_keywords(&["enchant"], HISTORIANS_WISDOM)
            .with_mana_cost(cost(vec![ManaCostShard::Green], 2))
            .id();
        add_lands(&mut scenario, ManaColor::Red, 4);
        scenario.with_library_top(P0, &["Library A", "Library B"]);
        let host = if on_kodama { kodama } else { giant };
        let mut runner = scenario.build();
        let mut events = Vec::new();
        kodama_puts_aura(&mut runner, giant, wisdom, host, &mut events);
        assert_eq!(draws(&events), usize::from(on_kodama));
        assert_eq!(completed_moves(&events, kodama), 1);
    }
}

// --- "Whenever ... enters this turn" ------------------------------------------------------

/// CR 603.7b: the entry of an Aura whose host was asked for is offered to Rite of
/// Harmony once. Mind Stone, which Rite ignores, triggers Kodama.
#[test]
fn rite_of_harmony_sees_a_lone_aura_enter_once_after_its_host_is_chosen() {
    let mut scenario = main_phase(FormatConfig::standard());
    let kodama = add_kodama(&mut scenario);
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let rite = scenario
        .add_spell_to_hand_from_oracle(P0, "Rite of Harmony", true, RITE_OF_HARMONY)
        .with_mana_cost(cost(vec![ManaCostShard::Green, ManaCostShard::White], 0))
        .id();
    let mind_stone = scenario
        .add_artifact_to_hand_from_oracle(P0, "Mind Stone", MIND_STONE)
        .with_mana_cost(cost(vec![], 2))
        .id();
    let pacifism = scenario
        .add_creature_to_hand(P0, "Pacifism", 0, 0)
        .as_enchantment()
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(&["Enchant"], PACIFISM)
        .with_mana_cost(cost(vec![ManaCostShard::White], 1))
        .id();
    add_lands(&mut scenario, ManaColor::Green, 2);
    add_lands(&mut scenario, ManaColor::White, 2);
    scenario.with_library_top(P0, &["Library A", "Library B", "Library C"]);
    let mut runner = scenario.build();
    let mut events = Vec::new();
    cast(&mut runner, rite, &mut events);
    resolve(&mut runner, &mut events);
    assert_done(&runner, P0);
    kodama_puts_aura(&mut runner, mind_stone, pacifism, bears, &mut events);
    assert_eq!(draws(&events), 1);
    assert_eq!(completed_moves(&events, kodama), 1);
}

/// First Day of Class, in P0's hand.
fn add_first_day(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "First Day of Class", true, FIRST_DAY_OF_CLASS)
        .with_mana_cost(cost(vec![ManaCostShard::Red], 1))
        .id()
}

/// P0 casts First Day of Class and declines to learn; P0 owns no Lesson.
fn resolve_first_day(runner: &mut GameRunner, spell: ObjectId, events: &mut Vec<GameEvent>) {
    cast(runner, spell, events);
    resolve(runner, events);
    if !runner.state().players[0].hand.is_empty() {
        match &runner.state().waiting_for {
            WaitingFor::LearnChoice { player, .. } => assert_eq!(*player, P0),
            other => panic!("expected the learn choice, got {other:?}"),
        }
        act(
            runner,
            GameAction::LearnDecision {
                choice: LearnOption::Skip,
            },
            events,
        );
    }
    assert_done(runner, P0);
}

/// First Day of Class triggered for `creature` exactly once.
fn assert_first_day_once(runner: &GameRunner, creature: ObjectId, what: &str) {
    let object = &runner.state().objects[&creature];
    assert_eq!(object.zone, Zone::Battlefield, "{what}");
    assert_eq!(
        object
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied(),
        Some(1),
        "{what}"
    );
    assert!(object.has_keyword(&Keyword::Haste), "{what}");
}

fn add_soldier(scenario: &mut GameScenario, name: &str, toughness: i32) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, name, 2, toughness)
        .with_subtypes(vec!["Human", "Soldier"])
        .id()
}

/// CR 508.4 + CR 603.7b: the question of what the creature attacks holds its entry;
/// the answer offers that entry to First Day of Class once. Preeminent Captain puts
/// a lone or a chosen Soldier, Yore-Tiller Nephilim its target.
#[test]
fn first_day_of_class_sees_a_creature_put_attacking_once() {
    for route in ["lone", "chosen", "targeted"] {
        let mut scenario = main_phase(FormatConfig::standard());
        let first_day = add_first_day(&mut scenario);
        add_lands(&mut scenario, ManaColor::Red, 2);
        let (attacker, entrant, other) = if route == "targeted" {
            let nephilim = scenario
                .add_creature(P0, "Yore-Tiller Nephilim", 2, 2)
                .with_subtypes(vec!["Nephilim"])
                .from_oracle_text(YORE_TILLER_NEPHILIM)
                .id();
            (nephilim, add_bears_to_graveyard(&mut scenario), None)
        } else {
            let captain = scenario
                .add_creature(P0, "Preeminent Captain", 2, 2)
                .with_subtypes(vec!["Kithkin", "Soldier"])
                .from_oracle_text_with_keywords(&["First strike"], PREEMINENT_CAPTAIN)
                .id();
            let vanguard = add_soldier(&mut scenario, "Elite Vanguard", 1);
            let other = (route == "chosen").then(|| add_soldier(&mut scenario, "Glory Seeker", 2));
            (captain, vanguard, other)
        };
        let mut runner = scenario.build();
        let mut events = Vec::new();
        resolve_first_day(&mut runner, first_day, &mut events);
        runner.advance_to_combat();
        events.extend(
            runner
                .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
                .expect("the attack on P1")
                .events,
        );
        resolve(&mut runner, &mut events);
        if route != "targeted" {
            decide(&mut runner, true, &mut events);
        }
        if let Some(other) = other {
            choose_card(&mut runner, &[entrant, other], entrant, &mut events);
        }
        match &runner.state().waiting_for {
            WaitingFor::EntryAttackTargetChoice {
                player, object_id, ..
            } => assert_eq!((*player, *object_id), (P0, entrant), "{route}"),
            other => panic!("{route}: expected what it attacks, got {other:?}"),
        }
        act(
            &mut runner,
            GameAction::ChooseEntryAttackTarget {
                target: AttackTarget::Player(P2),
            },
            &mut events,
        );
        resolve(&mut runner, &mut events);
        assert_done(&runner, P0);
        assert_first_day_once(&runner, entrant, route);
        assert_eq!(completed_moves(&events, attacker), 1, "{route}");
    }
}

/// CR 603.2c: the same count with no question, and with Clone's, whose own entry is
/// held until it is answered.
#[test]
fn first_day_of_class_sees_a_lone_creature_put_by_howlpack_piper_once() {
    for clone in [false, true] {
        let mut scenario = main_phase(FormatConfig::standard());
        let first_day = add_first_day(&mut scenario);
        let piper = scenario
            .add_creature(P0, "Howlpack Piper", 2, 2)
            .with_subtypes(vec!["Human", "Werewolf"])
            .from_oracle_text_with_keywords(&["Daybound"], HOWLPACK_PIPER)
            .id();
        add_lands(&mut scenario, ManaColor::Red, 2);
        add_lands(&mut scenario, ManaColor::Green, 2);
        let giant = scenario
            .add_creature(P1, "Hill Giant", 3, 3)
            .with_subtypes(vec!["Giant"])
            .id();
        let entrant = if clone {
            scenario
                .add_creature_to_hand(P0, "Clone", 0, 0)
                .with_subtypes(vec!["Shapeshifter"])
                .from_oracle_text(CLONE)
                .id()
        } else {
            scenario
                .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
                .with_subtypes(vec!["Bear"])
                .id()
        };
        let mut runner = scenario.build();
        let mut events = Vec::new();
        resolve_first_day(&mut runner, first_day, &mut events);
        activate(&mut runner, piper, &mut events);
        resolve(&mut runner, &mut events);
        decide(&mut runner, true, &mut events);
        if clone {
            decide_copy(&mut runner, true, &mut events);
            copy(&mut runner, entrant, giant, &mut events);
        }
        resolve(&mut runner, &mut events);
        assert_done(&runner, P0);
        assert_first_day_once(
            &runner,
            entrant,
            if clone { "Clone" } else { "Grizzly Bears" },
        );
    }
}

// --- Triskelion with two counter replacements -----------------------------------------

/// P0's game with Hardened Scales, Branching Evolution and one Triskelion card.
struct Counters {
    runner: GameRunner,
    triskelion: ObjectId,
    /// Howlpack Piper, or Zombify in hand.
    mover: ObjectId,
    lone_pick: bool,
    first_day: Option<ObjectId>,
    events: Vec<GameEvent>,
}

/// Triskelion waits in P0's hand for Howlpack Piper (`lone_pick`), else in P0's
/// graveyard for Zombify. P1 controls Soul Warden unless P0 holds First Day of Class.
fn counters(lone_pick: bool, first_day: bool) -> Counters {
    let mut scenario = main_phase(FormatConfig::standard());
    scenario.add_enchantment_from_oracle(P0, "Hardened Scales", HARDENED_SCALES);
    scenario.add_enchantment_from_oracle(P0, "Branching Evolution", BRANCHING_EVOLUTION);
    let first_day = if first_day {
        add_lands(&mut scenario, ManaColor::Red, 2);
        Some(add_first_day(&mut scenario))
    } else {
        scenario.add_creature_from_oracle(P1, "Soul Warden", 1, 1, SOUL_WARDEN);
        None
    };
    let mover = if lone_pick {
        add_lands(&mut scenario, ManaColor::Green, 2);
        scenario
            .add_creature(P0, "Howlpack Piper", 2, 2)
            .with_subtypes(vec!["Human", "Werewolf"])
            .from_oracle_text_with_keywords(&["Daybound"], HOWLPACK_PIPER)
            .id()
    } else {
        add_lands(&mut scenario, ManaColor::Black, 4);
        scenario
            .add_spell_to_hand_from_oracle(P0, "Zombify", false, ZOMBIFY)
            .with_mana_cost(cost(vec![ManaCostShard::Black], 3))
            .id()
    };
    let card = if lone_pick {
        scenario.add_creature_to_hand(P0, "Triskelion", 1, 1)
    } else {
        scenario.add_creature_to_graveyard(P0, "Triskelion", 1, 1)
    }
    .as_artifact_creature()
    .with_subtypes(vec!["Construct"])
    .from_oracle_text(TRISKELION)
    .with_mana_cost(cost(vec![], 6))
    .id();
    Counters {
        runner: scenario.build(),
        triskelion: card,
        mover,
        lone_pick,
        first_day,
        events: Vec::new(),
    }
}

impl Counters {
    /// Puts Triskelion onto the battlefield, up to the order of its counters.
    fn put(&mut self) {
        if let Some(first_day) = self.first_day {
            resolve_first_day(&mut self.runner, first_day, &mut self.events);
        }
        if self.lone_pick {
            activate(&mut self.runner, self.mover, &mut self.events);
            resolve(&mut self.runner, &mut self.events);
            decide(&mut self.runner, true, &mut self.events);
        } else {
            cast(&mut self.runner, self.mover, &mut self.events);
            resolve(&mut self.runner, &mut self.events);
        }
    }

    /// CR 616.1: P0 orders the two counter replacements, Hardened Scales first.
    fn scales_first(&mut self) {
        let index = match &self.runner.state().waiting_for {
            WaitingFor::ReplacementChoice {
                player, candidates, ..
            } => {
                assert_eq!(*player, P0);
                assert_eq!(candidates.len(), 2, "{candidates:?}");
                let position = |name: &str| {
                    candidates
                        .iter()
                        .position(|candidate| candidate.source_name == name)
                        .unwrap_or_else(|| panic!("{name} is offered: {candidates:?}"))
                };
                position("Branching Evolution");
                position("Hardened Scales")
            }
            other => panic!("expected the order of the counter effects, got {other:?}"),
        };
        act(
            &mut self.runner,
            GameAction::ChooseReplacement { index },
            &mut self.events,
        );
    }

    fn assert_plus_counters(&self, expected: u32, what: &str) {
        let object = &self.runner.state().objects[&self.triskelion];
        assert_eq!(object.zone, Zone::Battlefield, "{what}");
        assert_eq!(
            object
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied(),
            Some(expected),
            "{what}"
        );
    }
}

/// CR 603.2c: the order of Triskelion's counters pauses its entry, and Soul Warden
/// sees that entry once.
#[test]
fn soul_warden_sees_an_entry_paused_on_its_counters_once() {
    for (lone_pick, what) in [(true, "lone pick"), (false, "targeted return")] {
        let mut game = counters(lone_pick, false);
        game.put();
        game.scales_first();
        assert_priority(&game.runner, P0);
        assert_eq!(game.runner.state().stack.len(), 1, "{what}");
        game.assert_plus_counters((3 + 1) * 2, what);
        resolve(&mut game.runner, &mut game.events);
        assert_done(&game.runner, P0);
        assert_eq!(game.runner.life(P1), 21, "{what}");
        assert_eq!(completed_moves(&game.events, game.mover), 1, "{what}");
    }
}

/// CR 603.2c + CR 603.7b: the same for a delayed trigger. Its own counter is
/// ordered too, so one trigger adds four.
#[test]
fn first_day_of_class_sees_an_entry_paused_on_its_counters_once() {
    for (lone_pick, what) in [(true, "lone pick"), (false, "targeted return")] {
        let mut game = counters(lone_pick, true);
        game.put();
        game.scales_first();
        assert_priority(&game.runner, P0);
        assert_eq!(game.runner.state().stack.len(), 1, "{what}");
        game.assert_plus_counters((3 + 1) * 2, what);
        resolve(&mut game.runner, &mut game.events);
        game.scales_first();
        resolve(&mut game.runner, &mut game.events);
        assert_done(&game.runner, P0);
        game.assert_plus_counters((3 + 1) * 2 + (1 + 1) * 2, what);
        assert!(
            game.runner.state().objects[&game.triskelion].has_keyword(&Keyword::Haste),
            "{what}"
        );
    }
}
