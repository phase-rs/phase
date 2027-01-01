//! "If ... this way" checks on a second instruction (Rowdy Crew, Vengeful
//! Rebirth, Cache Grab), part of phase-rs/phase#12759.
//!
//! CR 608.2c: the second instruction happens only when what the first one
//! actually did satisfies the check. Every row has three players and answers
//! each prompt through public actions.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const ROWDY_CREW: &str = "Trample\nWhen this creature enters, draw three cards, then discard two \
cards at random. If two cards that share a card type are discarded this way, put two +1/+1 \
counters on this creature.";
const VENGEFUL_REBIRTH: &str = "Return target card from your graveyard to your hand. If you \
return a nonland card to your hand this way, Vengeful Rebirth deals damage equal to that card's \
mana value to any target.\nExile Vengeful Rebirth.";
const LIBRARY_OF_LENG: &str = "You have no maximum hand size.\nIf an effect causes you to discard \
a card, discard it, but you may put it on top of your library instead of into your graveyard.";
const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.\nIf a card or \
token would be put into a graveyard from anywhere, exile it instead.";
const MOX_AMBER: &str =
    "{T}: Add one mana of any color among legendary creatures and planeswalkers you control.";
const HONDEN_OF_SEEING_WINDS: &str =
    "At the beginning of your upkeep, draw a card for each Shrine you control.";
const GLADE_OF_THE_PUMP_SPELLS: &str = "(You have to pay {2}{G} to play this land as your land \
drop. It's green.)\nWhen Glade of the Pump Spells enters the battlefield, up to one target \
creature gets +2/+2 and gains trample until end of turn.\n{T}: Add {G}{G}.";
const CREMATE: &str = "Exile target card from a graveyard.\nDraw a card.";
const MURDER: &str = "Destroy target creature.";
const CACHE_GRAB: &str = "Mill four cards. You may put a permanent card from among the cards \
milled this way into your hand. If you control a Squirrel or returned a Squirrel card to your \
hand this way, create a Food token. (To mill four cards, put the top four cards of your library \
into your graveyard. A Food token is an artifact with \"{2}, {T}, Sacrifice this token: You gain \
3 life.\")";
const TOSKI: &str = "This spell can't be countered.\nIndestructible\nToski attacks each combat if \
able.\nWhenever a creature you control deals combat damage to a player, draw a card.";

fn cost(shards: Vec<ManaCostShard>, generic: u32) -> ManaCost {
    ManaCost::Cost { shards, generic }
}

fn zone(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .expect("player exists")
        .life
}

/// Casts `spell` for `caster`, who holds priority. A non-empty `targets` must
/// be asked for in one prompt with that many slots.
fn cast(runner: &mut GameRunner, caster: PlayerId, spell: ObjectId, targets: &[TargetRef]) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast the card");
    if !targets.is_empty() {
        match &runner.state().waiting_for {
            WaitingFor::TargetSelection {
                player,
                target_slots,
                ..
            } => {
                assert_eq!(*player, caster);
                assert_eq!(target_slots.len(), targets.len());
            }
            other => panic!("expected a target prompt, got {other:?}"),
        }
        runner
            .act(GameAction::SelectTargets {
                targets: targets.to_vec(),
            })
            .expect("choose the targets");
    }
    assert_priority(runner, caster);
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

/// P0 holds priority on an empty stack.
fn assert_complete(runner: &GameRunner) {
    assert_priority(runner, P0);
    assert!(runner.state().stack.is_empty());
}

fn dealt_damage(events: &[GameEvent]) -> bool {
    events
        .iter()
        .any(|event| matches!(event, GameEvent::DamageDealt { .. }))
}

// --- Rowdy Crew -------------------------------------------------------------

#[derive(Clone, Copy)]
enum Library {
    Creatures,
    /// Legendary creature, artifact and enchantment: no card type in common.
    Legendaries,
    ArtifactCreatures,
}

#[derive(Clone, Copy)]
enum Discards {
    Plain,
    RestInPeace,
    /// Library of Leng, answering each of its two prompts.
    Leng {
        accept: bool,
    },
}

/// P0 casts Rowdy Crew with an otherwise empty hand and exactly `library` to
/// draw. Returns the runner, the Crew and the number of Leng prompts.
fn rowdy_crew(library: Library, discards: Discards) -> (GameRunner, ObjectId, usize) {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let crew = scenario
        .add_creature_to_hand(P0, "Rowdy Crew", 3, 3)
        .from_oracle_text_with_keywords(&["Trample"], ROWDY_CREW)
        .with_mana_cost(cost(vec![ManaCostShard::Red, ManaCostShard::Red], 2))
        .id();
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Red);
    }
    match library {
        Library::Creatures => {
            scenario.add_creature_to_library_top(P0, "Grizzly Bears", 2, 2);
            scenario.add_creature_to_library_top(P0, "Hill Giant", 3, 3);
            scenario.add_creature_to_library_top(P0, "Earth Elemental", 4, 5);
        }
        Library::Legendaries => {
            scenario
                .add_creature_to_library_top(P0, "Isamaru, Hound of Konda", 2, 2)
                .as_legendary();
            scenario
                .add_creature_to_library_top(P0, "Mox Amber", 0, 0)
                .as_artifact()
                .as_legendary()
                .from_oracle_text(MOX_AMBER);
            scenario
                .add_creature_to_library_top(P0, "Honden of Seeing Winds", 0, 0)
                .as_enchantment()
                .as_legendary()
                .from_oracle_text(HONDEN_OF_SEEING_WINDS);
        }
        Library::ArtifactCreatures => {
            scenario
                .add_creature_to_library_top(P0, "Memnite", 1, 1)
                .as_artifact_creature();
            scenario
                .add_creature_to_library_top(P0, "Ornithopter", 0, 2)
                .as_artifact_creature()
                .from_oracle_text_with_keywords(&["Flying"], "Flying");
            scenario
                .add_creature_to_library_top(P0, "Yotian Soldier", 1, 4)
                .as_artifact_creature()
                .from_oracle_text_with_keywords(&["Vigilance"], "Vigilance");
        }
    }
    match discards {
        Discards::Plain => {}
        Discards::RestInPeace => {
            scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
        }
        Discards::Leng { .. } => {
            scenario.add_artifact_from_oracle(P0, "Library of Leng", LIBRARY_OF_LENG);
        }
    }
    let mut runner = scenario.build();
    let mut events = Vec::new();
    cast(&mut runner, P0, crew, &[]);
    resolve(&mut runner, &mut events);

    let mut prompts = 0;
    if let Discards::Leng { accept } = discards {
        while let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = runner.state().waiting_for.clone()
        {
            assert_eq!(player, P0);
            let index = candidates
                .iter()
                .position(|candidate| (candidate.description != "Decline") == accept)
                .unwrap_or_else(|| panic!("Leng offers both answers: {candidates:?}"));
            runner
                .act(GameAction::ChooseReplacement { index })
                .expect("answer Library of Leng");
            prompts += 1;
            assert!(prompts <= 2, "one prompt per discarded card");
            resolve(&mut runner, &mut events);
        }
    }
    assert_complete(&runner);
    assert_eq!(zone(&runner, crew), Zone::Battlefield);
    assert_eq!(
        runner.state().players[0].hand.len(),
        1,
        "drew 3, discarded 2"
    );
    (runner, crew, prompts)
}

fn plus_counters(runner: &GameRunner, object: ObjectId) -> u32 {
    runner.state().objects[&object]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

#[test]
fn rowdy_crew_gets_counters_for_two_discarded_creatures() {
    let (runner, crew, _) = rowdy_crew(Library::Creatures, Discards::Plain);
    assert_eq!(runner.state().players[0].graveyard.len(), 2);
    assert_eq!(plus_counters(&runner, crew), 2);
}

/// CR 205.4a: legendary is a supertype, not a card type.
#[test]
fn rowdy_crew_gets_no_counters_when_no_card_type_is_shared() {
    let (runner, crew, _) = rowdy_crew(Library::Legendaries, Discards::Plain);
    assert_eq!(runner.state().players[0].graveyard.len(), 2);
    assert_eq!(plus_counters(&runner, crew), 0);
}

#[test]
fn rowdy_crew_gets_only_two_counters_for_two_shared_types() {
    let (runner, crew, _) = rowdy_crew(Library::ArtifactCreatures, Discards::Plain);
    assert_eq!(runner.state().players[0].graveyard.len(), 2);
    assert_eq!(plus_counters(&runner, crew), 2);
}

/// CR 614.6: Rest in Peace changes only where the discarded card goes.
#[test]
fn rowdy_crew_counts_discards_exiled_by_rest_in_peace() {
    let (runner, crew, _) = rowdy_crew(Library::Creatures, Discards::RestInPeace);
    assert_eq!(runner.state().exile.len(), 2);
    assert_eq!(plus_counters(&runner, crew), 2);
}

/// CR 701.9c: unrevealed cards put into the library have undefined types.
#[test]
fn rowdy_crew_cannot_compare_cards_hidden_by_library_of_leng() {
    let (runner, crew, prompts) = rowdy_crew(Library::Creatures, Discards::Leng { accept: true });
    assert_eq!(prompts, 2);
    assert_eq!(runner.state().players[0].library.len(), 2);
    assert_eq!(plus_counters(&runner, crew), 0);
}

#[test]
fn rowdy_crew_compares_cards_when_library_of_leng_is_declined() {
    let (runner, crew, prompts) = rowdy_crew(Library::Creatures, Discards::Leng { accept: false });
    assert_eq!(prompts, 2);
    assert_eq!(runner.state().players[0].graveyard.len(), 2);
    assert_eq!(plus_counters(&runner, crew), 2);
}

// --- Vengeful Rebirth -------------------------------------------------------

struct Rebirth {
    runner: GameRunner,
    spell: ObjectId,
    /// Mana value 4.
    giant: ObjectId,
    /// Mana value 2.
    bears: ObjectId,
    /// A land with mana value 3.
    glade: ObjectId,
    /// P2's 4/5 with mana value 5.
    elemental: ObjectId,
    cremate: ObjectId,
    murder: ObjectId,
    events: Vec<GameEvent>,
}

fn add_rebirth(scenario: &mut GameScenario) -> ObjectId {
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Vengeful Rebirth", false, VENGEFUL_REBIRTH)
        .with_mana_cost(cost(vec![ManaCostShard::Red, ManaCostShard::Green], 4))
        .id();
    for _ in 0..5 {
        scenario.add_basic_land(P0, ManaColor::Green);
    }
    scenario.add_basic_land(P0, ManaColor::Red);
    spell
}

fn rebirth() -> Rebirth {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = add_rebirth(&mut scenario);
    let giant = scenario
        .add_creature_to_graveyard(P0, "Hill Giant", 3, 3)
        .with_mana_cost(cost(vec![ManaCostShard::Red], 3))
        .id();
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(cost(vec![ManaCostShard::Green], 1))
        .id();
    let glade = scenario
        .add_land_to_graveyard(P0, "Glade of the Pump Spells")
        .from_oracle_text(GLADE_OF_THE_PUMP_SPELLS)
        .with_mana_cost(cost(vec![ManaCostShard::Green], 2))
        .id();
    let elemental = scenario
        .add_creature(P2, "Earth Elemental", 4, 5)
        .with_mana_cost(cost(vec![ManaCostShard::Red, ManaCostShard::Red], 3))
        .id();
    // A second creature, so Murder asks for its target.
    scenario.add_creature(P2, "Hill Giant", 3, 3);
    let cremate = scenario
        .add_spell_to_hand_from_oracle(P1, "Cremate", true, CREMATE)
        .with_mana_cost(cost(vec![ManaCostShard::Black], 0))
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P1, "Murder", true, MURDER)
        .with_mana_cost(cost(vec![ManaCostShard::Black, ManaCostShard::Black], 1))
        .id();
    for _ in 0..4 {
        scenario.add_basic_land(P1, ManaColor::Black);
    }
    // Cremate draws a card.
    scenario.with_library_top(P1, &["Library A", "Library B"]);
    Rebirth {
        runner: scenario.build(),
        spell,
        giant,
        bears,
        glade,
        elemental,
        cremate,
        murder,
        events: Vec::new(),
    }
}

impl Rebirth {
    /// CR 601.2c: both targets are announced as the spell is cast.
    fn announce(&mut self, card: ObjectId, damaged: TargetRef) {
        cast(
            &mut self.runner,
            P0,
            self.spell,
            &[TargetRef::Object(card), damaged],
        );
    }

    fn pass_to_p1(&mut self) {
        self.events
            .extend(self.runner.pass_holding_team().expect("pass priority"));
        assert_priority(&self.runner, P1);
    }

    fn finish(&mut self) {
        resolve(&mut self.runner, &mut self.events);
        assert_complete(&self.runner);
    }

    fn assert_life(&self, p1: i32, p2: i32) {
        assert_eq!(life(&self.runner, P1), p1);
        assert_eq!(life(&self.runner, P2), p2);
    }
}

#[test]
fn vengeful_rebirth_deals_the_returned_cards_mana_value() {
    let mut game = rebirth();
    game.announce(game.giant, TargetRef::Player(P2));
    game.finish();
    assert_eq!(zone(&game.runner, game.giant), Zone::Hand);
    game.assert_life(20, 16);
    assert_eq!(zone(&game.runner, game.spell), Zone::Exile);
}

#[test]
fn vengeful_rebirth_deals_no_damage_for_a_returned_land() {
    let mut game = rebirth();
    game.announce(game.glade, TargetRef::Player(P2));
    game.finish();
    assert_eq!(zone(&game.runner, game.glade), Zone::Hand);
    assert!(!dealt_damage(&game.events));
    game.assert_life(20, 20);
    assert_eq!(zone(&game.runner, game.spell), Zone::Exile);
}

#[test]
fn vengeful_rebirth_reads_the_returned_card_not_the_damaged_creature() {
    let mut game = rebirth();
    game.announce(game.bears, TargetRef::Object(game.elemental));
    game.finish();
    assert_eq!(zone(&game.runner, game.bears), Zone::Hand);
    assert_eq!(
        game.runner.state().objects[&game.elemental].damage_marked(Reader::Outside),
        2
    );
}

#[test]
fn vengeful_rebirth_deals_no_damage_when_the_card_left_the_graveyard() {
    let mut game = rebirth();
    game.announce(game.giant, TargetRef::Player(P2));
    game.pass_to_p1();
    cast(
        &mut game.runner,
        P1,
        game.cremate,
        &[TargetRef::Object(game.giant)],
    );
    game.finish();
    assert_eq!(zone(&game.runner, game.giant), Zone::Exile);
    assert!(!dealt_damage(&game.events));
    game.assert_life(20, 20);
    assert_eq!(zone(&game.runner, game.spell), Zone::Exile);
}

#[test]
fn vengeful_rebirth_returns_the_card_when_the_damaged_creature_is_gone() {
    let mut game = rebirth();
    game.announce(game.giant, TargetRef::Object(game.elemental));
    game.pass_to_p1();
    cast(
        &mut game.runner,
        P1,
        game.murder,
        &[TargetRef::Object(game.elemental)],
    );
    game.finish();
    assert_eq!(zone(&game.runner, game.elemental), Zone::Graveyard);
    assert_eq!(zone(&game.runner, game.giant), Zone::Hand);
    assert!(!dealt_damage(&game.events));
    assert_eq!(zone(&game.runner, game.spell), Zone::Exile);
}

/// CR 608.2b: with both targets illegal the spell doesn't resolve.
#[test]
fn vengeful_rebirth_with_both_targets_gone_goes_to_the_graveyard() {
    let mut game = rebirth();
    game.announce(game.giant, TargetRef::Object(game.elemental));
    game.pass_to_p1();
    cast(
        &mut game.runner,
        P1,
        game.cremate,
        &[TargetRef::Object(game.giant)],
    );
    cast(
        &mut game.runner,
        P1,
        game.murder,
        &[TargetRef::Object(game.elemental)],
    );
    game.finish();
    assert_eq!(zone(&game.runner, game.giant), Zone::Exile);
    assert_eq!(zone(&game.runner, game.elemental), Zone::Graveyard);
    assert!(!dealt_damage(&game.events));
    assert_eq!(zone(&game.runner, game.spell), Zone::Graveyard);
}

/// CR 903.9b: P0 answers whether the commander goes to `wanted`.
fn choose_commander_zone(runner: &mut GameRunner, events: &mut Vec<GameEvent>, wanted: &str) {
    let index = match &runner.state().waiting_for {
        WaitingFor::ReplacementChoice {
            player, candidates, ..
        } => {
            assert_eq!(*player, P0);
            candidates
                .iter()
                .position(|c| c.description.to_ascii_lowercase().contains(wanted))
                .unwrap_or_else(|| panic!("no {wanted:?} option: {candidates:?}"))
        }
        other => panic!("expected the commander's choice, got {other:?}"),
    };
    events.extend(
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose the commander's destination")
            .events,
    );
}

/// CR 903.9b + CR 614.6: a commander put into the command zone instead of the
/// hand was not returned to hand.
#[test]
fn vengeful_rebirth_checks_where_a_returned_commander_went() {
    for (wanted, expected_zone, expected_life) in [
        ("command zone", Zone::Command, 40),
        ("hand", Zone::Hand, 39),
    ] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 3, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let spell = add_rebirth(&mut scenario);
        let commander = scenario
            .add_creature_to_graveyard(P0, "Isamaru, Hound of Konda", 2, 2)
            .as_legendary()
            .commander()
            .with_mana_cost(cost(vec![ManaCostShard::White], 0))
            .id();
        // A second card, so the graveyard target is asked for.
        scenario.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2);
        let mut runner = scenario.build();
        // CR 903.9a: its owner already chose to leave it in the graveyard.
        runner
            .state_mut()
            .commander_declined_zone_return
            .insert(commander);

        cast(
            &mut runner,
            P0,
            spell,
            &[TargetRef::Object(commander), TargetRef::Player(P2)],
        );
        let mut events = Vec::new();
        resolve(&mut runner, &mut events);
        choose_commander_zone(&mut runner, &mut events, wanted);
        resolve(&mut runner, &mut events);
        assert_complete(&runner);

        assert_eq!(zone(&runner, commander), expected_zone, "{wanted}");
        assert_eq!(life(&runner, P2), expected_life, "{wanted}");
        assert_eq!(
            dealt_damage(&events),
            expected_zone == Zone::Hand,
            "{wanted}"
        );
        assert_eq!(zone(&runner, spell), Zone::Exile);
    }
}

// --- Cache Grab -------------------------------------------------------------

/// Mills a Squirrel commander, chooses it and sends it to `wanted`. Returns its
/// final zone and P0's number of Foods.
fn cache_grab_squirrel_commander(wanted: &str) -> (Zone, usize) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::commander(), 3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Cache Grab", true, CACHE_GRAB)
        .with_mana_cost(cost(vec![ManaCostShard::Green], 1))
        .id();
    scenario.add_basic_land(P0, ManaColor::Green);
    scenario.add_basic_land(P0, ManaColor::Green);
    let commander = scenario
        .add_creature_to_library_top(P0, "Toski, Bearer of Secrets", 1, 1)
        .as_legendary()
        .with_subtypes(vec!["Squirrel"])
        .from_oracle_text_with_keywords(&["Indestructible"], TOSKI)
        .commander()
        .with_mana_cost(cost(vec![ManaCostShard::Green], 3))
        .id();
    scenario.add_creature_to_library_top(P0, "Grizzly Bears", 2, 2);
    scenario.add_creature_to_library_top(P0, "Hill Giant", 3, 3);
    scenario.add_creature_to_library_top(P0, "Earth Elemental", 4, 5);
    let mut runner = scenario.build();

    cast(&mut runner, P0, spell, &[]);
    let mut events = Vec::new();
    resolve(&mut runner, &mut events);
    match &runner.state().waiting_for {
        WaitingFor::EffectZoneChoice { player, cards, .. } => {
            assert_eq!(*player, P0);
            assert_eq!(cards.len(), 4, "every milled card is a permanent card");
            assert!(cards.contains(&commander));
        }
        other => panic!("expected the milled card choice, got {other:?}"),
    }
    events.extend(
        runner
            .act(GameAction::SelectCards {
                cards: vec![commander],
            })
            .expect("choose the commander")
            .events,
    );
    choose_commander_zone(&mut runner, &mut events, wanted);
    resolve(&mut runner, &mut events);
    assert_complete(&runner);

    let foods = runner
        .state()
        .objects
        .values()
        .filter(|object| {
            object.zone == Zone::Battlefield
                && object.controller == P0
                && object.name == "Food Token"
        })
        .count();
    (zone(&runner, commander), foods)
}

/// CR 608.2c: the commander was returned to hand.
#[test]
fn cache_grab_makes_a_food_for_a_squirrel_commander_put_into_hand() {
    assert_eq!(cache_grab_squirrel_commander("hand"), (Zone::Hand, 1));
}

/// CR 903.9b + CR 614.6: the commander was not returned to hand.
#[test]
fn cache_grab_makes_no_food_for_a_squirrel_commander_put_into_the_command_zone() {
    assert_eq!(
        cache_grab_squirrel_commander("command zone"),
        (Zone::Command, 0)
    );
}
