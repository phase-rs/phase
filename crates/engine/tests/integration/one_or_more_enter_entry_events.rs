//! "Whenever one or more … enter" and "whenever you create one or more …" trigger once for
//! each event that puts permanents onto the battlefield (CR 603.2c + CR 603.6a). One action is
//! one event, however many permanents it puts there (CR 608.2f), also when a replacement
//! effect enlarges it (CR 614.6); each later action of the same resolution — a new sentence, a
//! ", then" step, a further verb joined by "and" — is a later event (CR 608.2c + CR 700.1).
//!
//! Every card is built from its verbatim Oracle text (MTGJSON 5.3.0+20261224) and driven
//! through cast or activation, resolution and trigger placement by `apply`. Every board ends at
//! `Priority` on an empty stack; a prompt other than trigger ordering (and, for the three
//! activated abilities, their target, cost and mana payment, and for Tempt with Bunnies each
//! opponent's offer) fails the test.
//!
//! Elsewhere: a repeated keyword action and its one-creation control are
//! `spark_double_as_enters::unpaused_repeated_keyword_actions_are_separate_entry_events`; one
//! creation for several players is
//! `spark_double_as_enters::declined_final_seat_keeps_the_opponents_entry_apart_from_the_casters`.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, GameState, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const MARNEUS_CALGAR: &str = "Double strike\n\
Master Tactician \u{2014} Whenever one or more tokens you control enter, draw a card.\n\
Chapter Master \u{2014} {6}: Create two 2/2 white Astartes Warrior creature tokens with vigilance.";
const KAMBAL: &str = "Whenever one or more tokens your opponents control enter, for each of them, create a tapped token that's a copy of it. This ability triggers only once each turn.\n\
Whenever one or more tokens you control enter, each opponent loses 1 life and you gain 1 life.";
const STAFF_OF_THE_STORYTELLER: &str =
    "When this artifact enters, create a 1/1 white Spirit creature token with flying.\n\
Whenever you create one or more creature tokens, put a story counter on this artifact.\n\
{W}, {T}, Remove a story counter from this artifact: Draw a card.";
const ELEMENTAL_BOND: &str =
    "Whenever a creature you control with power 3 or greater enters, draw a card.";
const SATORU: &str = "Menace\n\
Whenever Satoru and/or one or more other nontoken creatures you control enter, if none of them were cast or no mana was spent to cast them, draw a card.";
const BESS: &str = "Whenever one or more other creatures you control with base power and toughness 1/1 enter, put a +1/+1 counter on Bess.\n\
Whenever Bess attacks, each other creature you control with base power and toughness 1/1 gets +X/+X until end of turn, where X is the number of +1/+1 counters on Bess.";
const ANOINTED_PROCESSION: &str = "If an effect would create one or more tokens under your control, it creates twice that many of those tokens instead.";
const PEREGRIN_TOOK: &str = "If one or more tokens would be created under your control, those tokens plus an additional Food token are created instead. (It's an artifact with \"{2}, {T}, Sacrifice this token: You gain 3 life.\")\n\
Sacrifice three Foods: Draw a card.";
const KOTIS: &str = "Once during each of your turns, you may cast a creature spell from your graveyard by exiling three other cards from your graveyard in addition to paying its other costs.\n\
Whenever one or more creatures you control enter, if one or more of them entered from a graveyard or was cast from a graveyard, put two +1/+1 counters on Kotis.";

const HARD_EVIDENCE: &str = "Create a 0/3 blue Crab creature token.\n\
Investigate. (Create a Clue token. It's an artifact with \"{2}, Sacrifice this token: Draw a card.\")";
const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";
const BESTIAL_MENACE: &str = "Create a 1/1 green Snake creature token, a 2/2 green Wolf creature token, and a 3/3 green Elephant creature token.";
const EYES_IN_THE_SKIES: &str = "Create a 1/1 white Bird creature token with flying, then populate. (Create a token that's a copy of a creature token you control.)";
const FIELD_TESTED_FRYING_PAN: &str = "When this Equipment enters, create a Food token, then create a 1/1 white Halfling creature token and attach this Equipment to it.\n\
Equipped creature has \"Whenever you gain life, this creature gets +X/+X until end of turn, where X is the amount of life you gained.\"\n\
Equip {2}";
const FROST_FAIR_LURE_FISH: &str = "When this creature enters, create two 1/1 blue Fish creature tokens and create two tapped Treasure tokens.\n\
Fish you control have haste and can't be blocked by Humans.\n\
Foretell {3}{U}{R}";
const SANDMAN: &str =
    "Sandman's power and toughness are each equal to the number of lands you control.\n\
Sandman can't be blocked by creatures with power 2 or less.\n\
{3}{G}{G}: Return this card and target land card from your graveyard to the battlefield tapped.";
const RETURN_UPON_THE_TIDE: &str = "Return target creature card from your graveyard to the battlefield. If it's an Elf, create two 1/1 green Elf Warrior creature tokens.\n\
Foretell {3}{B} (During your turn, you may pay {2} and exile this card from your hand face down. Cast it on a later turn for its foretell cost.)";
const THWART_THE_GRAVE: &str = "This spell costs {1} less to cast for each creature in your party. (Your party consists of up to one each of Cleric, Rogue, Warrior, and Wizard.)\n\
Return target creature card and up to one target Cleric, Rogue, Warrior, or Wizard creature card from your graveyard to the battlefield.";
const SIN: &str = "Flying\n\
Whenever Sin enters or attacks, exile a permanent card from your graveyard at random, then create a tapped token that's a copy of that card. If the exiled card is a land card, repeat this process.";
const TEMPT_WITH_BUNNIES: &str = "Tempting Offer \u{2014} Draw a card and create a 1/1 white Rabbit creature token. Then each opponent may draw a card and create a 1/1 white Rabbit creature token. For each opponent who does, you draw a card and you create a 1/1 white Rabbit creature token.";
const SLIMEFOOT_AND_SQUEE: &str = "Whenever Slimefoot and Squee enters or attacks, create a 1/1 green Saproling creature token.\n\
{1}{B}{R}{G}, Sacrifice a Saproling: Return this card and up to one other target creature card from your graveyard to the battlefield. Activate only as a sorcery.";
const RAT_KING: &str = "Disappear \u{2014} At the beginning of your end step, if a permanent left the battlefield under your control this turn, create a 1/1 black Rat creature token and put a +1/+1 counter on Rat King.\n\
{T}, Sacrifice three Rats: Return target creature card and all other cards with the same name as that card from your graveyard to the battlefield tapped.";
const RAT_COLONY: &str = "This creature gets +1/+0 for each other Rat you control.\n\
A deck can have any number of cards named Rat Colony.";

const LIBRARY: [&str; 5] = ["Card A", "Card B", "Card C", "Card D", "Card E"];
const P2: PlayerId = PlayerId(2);

fn library_size(state: &GameState, player: PlayerId) -> usize {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .map(|p| p.library.len())
        .expect("player exists")
}

fn tokens_named(state: &GameState, player: PlayerId, name: &str) -> usize {
    state
        .objects
        .values()
        .filter(|o| {
            o.is_token && o.zone == Zone::Battlefield && o.controller == player && o.name == name
        })
        .count()
}

fn tokens_of(state: &GameState, player: PlayerId) -> usize {
    state
        .objects
        .values()
        .filter(|o| o.is_token && o.zone == Zone::Battlefield && o.controller == player)
        .count()
}

fn pool(units: &[ManaType]) -> Vec<ManaUnit> {
    units
        .iter()
        .map(|kind| ManaUnit::new(*kind, ObjectId(0), false, vec![]))
        .collect()
}

/// Pass priority, ordering simultaneous triggers as offered, until a player has priority with
/// an empty stack. Any other prompt fails the test.
fn settle(runner: &mut GameRunner) {
    for _ in 0..80 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the action is accepted");
    }
    panic!("the stack never emptied");
}

/// A main-phase board: P0 controls Marneus Calgar and has a five-card library, so cards
/// drawn = Marneus Calgar's triggers = entry events of tokens under P0's control.
fn marneus_board() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Marneus Calgar", 3, 5, MARNEUS_CALGAR)
        .as_legendary()
        .with_subtypes(vec!["Astartes", "Warrior"]);
    scenario.with_library_top(P0, &LIBRARY);
    scenario
}

/// Cast `card` from P0's hand with `targets` and settle. Returns the cards P0 drew.
fn cast_and_count_draws(runner: &mut GameRunner, card: ObjectId, targets: &[ObjectId]) -> usize {
    let before = library_size(runner.state(), P0);
    assert_eq!(before, LIBRARY.len(), "reach: a five-card library");
    let _ = runner.cast(card).target_objects(targets).commit();
    settle(runner);
    before - library_size(runner.state(), P0)
}

/// P0 controls Marneus Calgar and casts the instant or sorcery `oracle`.
fn marneus_draws(name: &str, instant: bool, oracle: &str) -> (GameRunner, usize) {
    let mut scenario = marneus_board();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, instant, oracle)
        .id();
    let mut runner = scenario.build();
    let drawn = cast_and_count_draws(&mut runner, spell, &[]);
    (runner, drawn)
}

/// T1 — CR 608.2c + CR 603.6a: Hard Evidence's two sentences are two actions. The Crab enters,
/// then the Clue: two events, two triggers.
#[test]
fn two_sentences_are_two_entry_events() {
    let (runner, drawn) = marneus_draws("Hard Evidence", false, HARD_EVIDENCE);
    let state = runner.state();
    assert_eq!(
        (
            tokens_named(state, P0, "Crab"),
            tokens_named(state, P0, "Clue")
        ),
        (1, 1),
        "reach: a Crab and a Clue"
    );
    assert_eq!(
        drawn, 2,
        "one draw for the Crab's entry, one for the Clue's"
    );
}

/// The life changes of (P0, P1) and P0's token count after P0, who controls Kambal,
/// Profiteering Mayor, resolves `oracle`. P1 makes no token, so only Kambal's second ability
/// ("Whenever one or more tokens you control enter, …") can trigger.
fn kambal_drain(name: &str, instant: bool, oracle: &str) -> (i32, i32, usize) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Kambal, Profiteering Mayor", 2, 4, KAMBAL)
        .as_legendary()
        .with_subtypes(vec!["Human", "Advisor"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, instant, oracle)
        .id();
    let mut runner = scenario.build();
    let before = (runner.life(P0), runner.life(P1));
    let _ = runner.cast(spell).commit();
    settle(&mut runner);
    assert_eq!(
        tokens_of(runner.state(), P1),
        0,
        "reach: the opponent made no token"
    );
    (
        runner.life(P0) - before.0,
        runner.life(P1) - before.1,
        tokens_of(runner.state(), P0),
    )
}

/// T2 — CR 603.2c + CR 603.6a: "each opponent loses 1 life and you gain 1 life" once for each
/// event that puts tokens onto the battlefield under Kambal's controller's control: twice for
/// Hard Evidence's two sentences and for Eyes in the Skies' creation and populate, once for
/// Raise the Alarm's one creation of two tokens.
#[test]
fn kambal_drains_once_for_each_entry_event() {
    assert_eq!(
        kambal_drain("Hard Evidence", false, HARD_EVIDENCE),
        (2, -2, 2),
        "two sentences"
    );
    assert_eq!(
        kambal_drain("Eyes in the Skies", true, EYES_IN_THE_SKIES),
        (2, -2, 2),
        "a creation, then populate"
    );
    assert_eq!(
        kambal_drain("Raise the Alarm", true, RAISE_THE_ALARM),
        (1, -1, 2),
        "one creation of two tokens"
    );
}

/// T3 — CR 608.2c + CR 701.36a: "…, then populate" is a second action. The Bird is on the
/// battlefield before populate copies it (Eyes in the Skies ruling 2024-01-12): two events.
#[test]
fn a_then_populate_is_a_second_entry_event() {
    let (runner, drawn) = marneus_draws("Eyes in the Skies", true, EYES_IN_THE_SKIES);
    assert_eq!(
        tokens_named(runner.state(), P0, "Bird"),
        2,
        "reach: the Bird and its copy"
    );
    assert_eq!(
        drawn, 2,
        "one draw for the Bird, one for the populated copy"
    );
}

/// T4 — CR 608.2c: Field-Tested Frying Pan's enters trigger creates a Food, then creates a
/// Halfling: two events. The attach puts nothing onto the battlefield and adds no event.
#[test]
fn a_then_creation_in_a_trigger_is_a_second_entry_event() {
    let mut scenario = marneus_board();
    let pan = scenario
        .add_artifact_to_hand_from_oracle(P0, "Field-Tested Frying Pan", FIELD_TESTED_FRYING_PAN)
        .with_subtypes(vec!["Equipment"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 2,
        })
        .id();
    scenario.with_mana_pool(
        P0,
        pool(&[ManaType::White, ManaType::Colorless, ManaType::Colorless]),
    );
    let mut runner = scenario.build();
    let drawn = cast_and_count_draws(&mut runner, pan, &[]);
    let state = runner.state();
    assert_eq!(
        state.objects[&pan].zone,
        Zone::Battlefield,
        "reach: the Pan resolved"
    );
    assert_eq!(
        (
            tokens_named(state, P0, "Food"),
            tokens_named(state, P0, "Halfling")
        ),
        (1, 1),
        "reach: a Food and a Halfling"
    );
    assert_eq!(drawn, 2, "one draw for the Food, one for the Halfling");
}

/// T5 — CR 608.2c + CR 700.1: Frost Fair Lure Fish says "create" twice. Each "create" is an
/// instruction followed in the order written: the Fish enter, then the Treasures.
#[test]
fn two_creation_verbs_joined_by_and_are_two_entry_events() {
    let mut scenario = marneus_board();
    let fish = scenario
        .add_creature_to_hand_from_oracle(P0, "Frost Fair Lure Fish", 7, 7, FROST_FAIR_LURE_FISH)
        .with_subtypes(vec!["Fish"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Red],
            generic: 5,
        })
        .id();
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Blue,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    let drawn = cast_and_count_draws(&mut runner, fish, &[]);
    let state = runner.state();
    assert_eq!(
        (
            tokens_named(state, P0, "Fish"),
            tokens_named(state, P0, "Treasure")
        ),
        (2, 2),
        "reach: two Fish tokens and two Treasures"
    );
    assert_eq!(drawn, 2, "one draw for the Fish, one for the Treasures");
}

/// T6 — CR 608.2f + CR 603.2c: Raise the Alarm's one action puts two tokens onto the
/// battlefield at once: one event, one trigger. The control of T1 and T3 in this harness.
#[test]
fn one_creation_of_two_tokens_is_one_entry_event() {
    let (runner, drawn) = marneus_draws("Raise the Alarm", true, RAISE_THE_ALARM);
    assert_eq!(
        tokens_named(runner.state(), P0, "Soldier"),
        2,
        "reach: two Soldiers"
    );
    assert_eq!(drawn, 1, "the two Soldiers entered together");
}

/// T7 — CR 608.2f: Bestial Menace has one "create" with a list of three tokens: one action,
/// one event, although the tokens differ.
#[test]
fn one_creation_of_differing_tokens_is_one_entry_event() {
    let (runner, drawn) = marneus_draws("Bestial Menace", false, BESTIAL_MENACE);
    let state = runner.state();
    assert_eq!(
        (
            tokens_named(state, P0, "Snake"),
            tokens_named(state, P0, "Wolf"),
            tokens_named(state, P0, "Elephant"),
        ),
        (1, 1, 1),
        "reach: a Snake, a Wolf and an Elephant"
    );
    assert_eq!(drawn, 1, "the three tokens entered together");
}

/// T8 — CR 614.6: under Anointed Procession, Raise the Alarm's creation is replaced by one
/// modified event that creates four Soldiers ("All of the tokens enter the battlefield
/// simultaneously", ruling 2017-04-18): one trigger.
#[test]
fn a_creation_enlarged_by_a_replacement_is_one_entry_event() {
    let mut scenario = marneus_board();
    scenario.add_enchantment_from_oracle(P0, "Anointed Procession", ANOINTED_PROCESSION);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Raise the Alarm", true, RAISE_THE_ALARM)
        .id();
    let mut runner = scenario.build();
    let drawn = cast_and_count_draws(&mut runner, spell, &[]);
    assert_eq!(
        tokens_named(runner.state(), P0, "Soldier"),
        4,
        "reach: the creation was doubled"
    );
    assert_eq!(drawn, 1, "the four Soldiers entered together");
}

/// The story counters on Staff of the Storyteller and P0's token count after P0 resolves
/// `oracle`.
fn staff_counters(name: &str, instant: bool, oracle: &str) -> (u32, usize) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let staff = scenario
        .add_artifact_from_oracle(P0, "Staff of the Storyteller", STAFF_OF_THE_STORYTELLER)
        .id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, name, instant, oracle)
        .id();
    let mut runner = scenario.build();
    let _ = runner.cast(spell).commit();
    settle(&mut runner);
    let state = runner.state();
    let counters = state.objects[&staff]
        .counters(Reader::Outside)
        .values()
        .copied()
        .sum::<u32>();
    (counters, tokens_of(state, P0))
}

/// T9 — CR 701.7a + CR 603.2c: "Whenever you create one or more creature tokens" triggers once
/// for each creation. Eyes in the Skies creates a Bird, then creates its copy: two creations.
/// Raise the Alarm creates two Soldiers at once: one.
#[test]
fn you_create_one_or_more_triggers_once_for_each_creation() {
    assert_eq!(
        staff_counters("Eyes in the Skies", true, EYES_IN_THE_SKIES),
        (2, 2),
        "a creation, then populate"
    );
    assert_eq!(
        staff_counters("Raise the Alarm", true, RAISE_THE_ALARM),
        (1, 2),
        "one creation of two tokens"
    );
}

/// T10 — CR 608.2f + CR 603.6a + CR 603.10: Sandman's "Return this card and target land card"
/// is one action on two cards, so they enter in one event. With two lands already under P0's
/// control, Sandman is a 3/3 immediately after that event, and Elemental Bond triggers. Read as
/// two events, Sandman would be observed as a 2/2 before the land arrived.
#[test]
fn one_return_of_this_card_and_a_target_is_one_entry_event() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_enchantment_from_oracle(P0, "Elemental Bond", ELEMENTAL_BOND);
    scenario.add_basic_land(P0, ManaColor::Green);
    scenario.add_basic_land(P0, ManaColor::Green);
    let sandman = scenario
        .add_creature_to_graveyard(P0, "Sandman, Shifting Scoundrel", 0, 0)
        .from_oracle_text(SANDMAN)
        .id();
    let mountain = scenario.add_land_to_graveyard(P0, "Mountain").id();
    scenario.with_library_top(P0, &LIBRARY);
    scenario.with_mana_pool(P0, pool(&[ManaType::Green; 5]));
    let mut runner = scenario.build();
    let before = library_size(runner.state(), P0);

    runner
        .act(GameAction::ActivateAbility {
            source_id: sandman,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Sandman's ability is activated from the graveyard");
    for _ in 0..80 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(mountain)),
            },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the action is accepted");
    }

    let state = runner.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "reach: settled"
    );
    assert_eq!(
        (state.objects[&sandman].zone, state.objects[&mountain].zone),
        (Zone::Battlefield, Zone::Battlefield),
        "reach: Sandman and the land returned"
    );
    assert_eq!(
        before - library_size(state, P0),
        1,
        "Sandman entered as a 3/3 with the land: Elemental Bond drew"
    );
}

/// T11 — CR 608.2f + CR 603.2c: Thwart the Grave's "Return target creature card and up to one
/// target Cleric, Rogue, Warrior, or Wizard creature card" is one action on two cards. Satoru's
/// "one or more other nontoken creatures you control enter" triggers once for both.
#[test]
fn one_return_of_two_targets_is_one_entry_event() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Satoru, the Infiltrator", 2, 3, SATORU)
        .as_legendary()
        .with_subtypes(vec!["Human", "Ninja", "Rogue"]);
    scenario.with_library_top(P0, &LIBRARY);
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let wizard = scenario
        .add_creature_to_graveyard(P0, "Fugitive Wizard", 1, 1)
        .with_subtypes(vec!["Human", "Wizard"])
        .id();
    let thwart = scenario
        .add_spell_to_hand_from_oracle(P0, "Thwart the Grave", false, THWART_THE_GRAVE)
        .id();
    let mut runner = scenario.build();
    let drawn = cast_and_count_draws(&mut runner, thwart, &[bears, wizard]);
    let state = runner.state();
    assert_eq!(
        (state.objects[&bears].zone, state.objects[&wizard].zone),
        (Zone::Battlefield, Zone::Battlefield),
        "reach: both cards returned"
    );
    assert_eq!(drawn, 1, "the two cards entered together: one trigger");
}

/// T13 — CR 608.2c + CR 603.2c: Return Upon the Tide returns a card, then creates tokens: two
/// actions, two events. Bess's "one or more other creatures you control with base power and
/// toughness 1/1 enter" triggers once for the returned 1/1 Elf and once for the two 1/1 Elf
/// Warriors — two counters — whichever collector checks each entry. No entry is counted in
/// two triggers and no trigger holds both events.
#[test]
fn a_returned_card_and_a_later_creation_are_two_entry_events() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let bess = scenario
        .add_creature_from_oracle(P0, "Bess, Soul Nourisher", 1, 1, BESS)
        .as_legendary()
        .with_subtypes(vec!["Human", "Citizen"])
        .id();
    let elf = scenario
        .add_creature_to_graveyard(P0, "Willow Elf", 1, 1)
        .with_subtypes(vec!["Elf"])
        .id();
    let tide = scenario
        .add_spell_to_hand_from_oracle(P0, "Return Upon the Tide", false, RETURN_UPON_THE_TIDE)
        .id();
    let mut runner = scenario.build();
    let _ = runner.cast(tide).target_objects(&[elf]).commit();
    settle(&mut runner);

    let state = runner.state();
    assert_eq!(
        (
            state.objects[&elf].zone,
            tokens_named(state, P0, "Elf Warrior")
        ),
        (Zone::Battlefield, 2),
        "reach: the Elf returned and two Elf Warriors were created"
    );
    let counters = state.objects[&bess]
        .counters(Reader::Outside)
        .values()
        .copied()
        .sum::<u32>();
    assert_eq!(
        counters, 2,
        "one trigger for the returned card, one for the two tokens"
    );
}

/// T14 — CR 614.6: under Peregrin Took, Raise the Alarm's creation is replaced by one modified
/// event ("those tokens plus an additional Food token are created instead"): the two Soldiers
/// and the Food enter together, so there is one trigger.
#[test]
fn a_creation_with_an_added_token_is_one_entry_event() {
    let mut scenario = marneus_board();
    scenario
        .add_creature_from_oracle(P0, "Peregrin Took", 2, 3, PEREGRIN_TOOK)
        .as_legendary()
        .with_subtypes(vec!["Halfling", "Citizen"]);
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Raise the Alarm", true, RAISE_THE_ALARM)
        .id();
    let mut runner = scenario.build();
    let drawn = cast_and_count_draws(&mut runner, spell, &[]);
    let state = runner.state();
    assert_eq!(
        (
            tokens_named(state, P0, "Soldier"),
            tokens_named(state, P0, "Food")
        ),
        (2, 1),
        "reach: two Soldiers and the added Food"
    );
    assert_eq!(drawn, 1, "the Soldiers and the Food entered together");
}

/// T15 — CR 608.2f + CR 603.2c: Slimefoot and Squee's "Return this card and up to one other
/// target creature card" is one action on two cards, the first of them the card itself. Kotis's
/// "one or more creatures you control enter, if one or more of them entered from a graveyard"
/// triggers once for both: two +1/+1 counters, not four. Slimefoot and Squee's own enters
/// trigger then creates a Saproling token, which did not enter from a graveyard (CR 603.4) and
/// adds no counter.
#[test]
fn one_return_headed_by_this_card_is_one_trigger() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kotis = scenario
        .add_creature_from_oracle(P0, "Kotis, Sibsig Champion", 3, 3, KOTIS)
        .as_legendary()
        .with_subtypes(vec!["Zombie", "Warrior"])
        .id();
    let saproling = scenario
        .add_creature(P0, "Saproling", 1, 1)
        .with_subtypes(vec!["Saproling"])
        .id();
    let slimefoot = scenario
        .add_creature_to_graveyard(P0, "Slimefoot and Squee", 3, 3)
        .from_oracle_text(SLIMEFOOT_AND_SQUEE)
        .id();
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: slimefoot,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Slimefoot and Squee's ability is activated from the graveyard");
    for _ in 0..80 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            },
            WaitingFor::PayCost { .. } => GameAction::SelectCards {
                cards: vec![saproling],
            },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the action is accepted");
    }

    let state = runner.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "reach: settled"
    );
    assert_eq!(
        (state.objects[&slimefoot].zone, state.objects[&bears].zone),
        (Zone::Battlefield, Zone::Battlefield),
        "reach: Slimefoot and Squee and the Bears returned"
    );
    assert_eq!(
        (
            state.objects[&saproling].zone,
            tokens_named(state, P0, "Saproling")
        ),
        (Zone::Graveyard, 1),
        "reach: the Saproling was sacrificed and the enters trigger made a token"
    );
    let counters = state.objects[&kotis]
        .counters(Reader::Outside)
        .values()
        .copied()
        .sum::<u32>();
    assert_eq!(counters, 2, "the two cards entered together: one trigger");
}

/// T16 — CR 608.2c + CR 603.2c: Sin, Spira's Punishment exiles a card, creates its copy, and
/// "If the exiled card is a land card, repeat[s] this process": the next pass begins after the
/// first pass's token exists. Two land cards in the graveyard give two passes, two tokens and
/// two entry events.
#[test]
fn a_process_repeated_on_a_condition_is_a_later_entry_event() {
    let mut scenario = marneus_board();
    let island = scenario.add_land_to_graveyard(P0, "Island").id();
    let mountain = scenario.add_land_to_graveyard(P0, "Mountain").id();
    let sin = scenario
        .add_creature_to_hand_from_oracle(P0, "Sin, Spira's Punishment", 7, 7, SIN)
        .as_legendary()
        .with_subtypes(vec!["Leviathan", "Avatar"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![
                ManaCostShard::Black,
                ManaCostShard::Green,
                ManaCostShard::Blue,
            ],
            generic: 4,
        })
        .id();
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Black,
            ManaType::Green,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    let drawn = cast_and_count_draws(&mut runner, sin, &[]);
    let state = runner.state();
    assert_eq!(
        (state.objects[&island].zone, state.objects[&mountain].zone),
        (Zone::Exile, Zone::Exile),
        "reach: both land cards were exiled, so the process ran twice"
    );
    assert_eq!(tokens_of(state, P0), 2, "reach: a copy of each land card");
    assert_eq!(drawn, 2, "one draw for each pass's token");
}

/// T17 — Tempt with Bunnies' third sentence, "For each opponent who does, you draw a card and
/// you create a 1/1 white Rabbit creature token", with two opponents who accepted. No ruling
/// says whether the caster's two Rabbits are one event or two ("Then the effect happens again
/// for you a number of times equal to the number of opponents who accepted", 2024-07-26), so
/// this row pins the reading the engine has, not a rule: Staff of the Storyteller's "Whenever
/// you create one or more creature tokens" triggers once for the opening Rabbit (CR 603.2c)
/// and once for the caster's Rabbits of the third sentence. The opponents' Rabbits are not created by the
/// Staff's controller.
#[test]
fn the_repetitions_of_a_counted_for_each_stay_together() {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let staff = scenario
        .add_artifact_from_oracle(P0, "Staff of the Storyteller", STAFF_OF_THE_STORYTELLER)
        .id();
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &LIBRARY);
    }
    let tempt = scenario
        .add_spell_to_hand_from_oracle(P0, "Tempt with Bunnies", false, TEMPT_WITH_BUNNIES)
        .id();
    let mut runner = scenario.build();
    let _ = runner.cast(tempt).commit();
    let mut offers = 0;
    for _ in 0..80 {
        let action = match &runner.state().waiting_for {
            WaitingFor::OptionalEffectChoice { source_id, .. } if *source_id == tempt => {
                offers += 1;
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the action is accepted");
    }

    let state = runner.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "reach: settled"
    );
    assert_eq!(offers, 2, "reach: both opponents were offered and accepted");
    assert_eq!(
        [P0, P1, P2].map(|player| tokens_named(state, player, "Rabbit")),
        [3, 1, 1],
        "reach: the opening Rabbit, one for each opponent, two for the caster"
    );
    let counters = state.objects[&staff]
        .counters(Reader::Outside)
        .values()
        .copied()
        .sum::<u32>();
    assert_eq!(
        counters, 2,
        "one trigger for the opening Rabbit, one for the caster's two repetitions"
    );
}

/// T18 — CR 603.6a + CR 603.2: each time an event puts permanents onto the battlefield, "all
/// permanents on the battlefield (including the newcomers) are checked" for enters triggers that
/// match it, so an ability of a permanent triggers for the event that put it there and for later
/// ones, and not for an entry event that was over before the permanent was on the battlefield.
/// Saheeli's Artistry's ruling (2016-09-20) states the principle: "If you choose both modes, the
/// tokens enter one at a time. Thus, if the token created by the second mode has an ability that
/// triggers “whenever an artifact enters the battlefield,” the token created by the first mode
/// will already be on the battlefield and won't cause that ability to trigger."
///
/// Sin, Spira's Punishment exiles the Island card and creates its copy, repeats the process,
/// then exiles Marneus Calgar and creates its copy. The token copy of Marneus Calgar is the only
/// "one or more tokens you control enter" ability on the board: it triggers for the event that
/// put it onto the battlefield, and not for the Island copy's earlier entry. The exile is "at
/// random"; the scenario's seed fixes it, and the first reach guard fails if Marneus Calgar is
/// exiled first (the process then stops and the Island card stays in the graveyard). An observer
/// that was on the battlefield before the resolution triggers for each of the two events:
/// `a_process_repeated_on_a_condition_is_a_later_entry_event`.
#[test]
fn a_newcomer_does_not_trigger_for_an_entry_event_that_preceded_it() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &LIBRARY);
    let marneus = scenario
        .add_creature_to_graveyard(P0, "Marneus Calgar", 3, 5)
        .from_oracle_text(MARNEUS_CALGAR)
        .as_legendary()
        .with_subtypes(vec!["Astartes", "Warrior"])
        .id();
    let island = scenario.add_land_to_graveyard(P0, "Island").id();
    let sin = scenario
        .add_creature_to_hand_from_oracle(P0, "Sin, Spira's Punishment", 7, 7, SIN)
        .as_legendary()
        .with_subtypes(vec!["Leviathan", "Avatar"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![
                ManaCostShard::Black,
                ManaCostShard::Green,
                ManaCostShard::Blue,
            ],
            generic: 4,
        })
        .id();
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Black,
            ManaType::Green,
            ManaType::Blue,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();
    let drawn = cast_and_count_draws(&mut runner, sin, &[]);
    let state = runner.state();
    assert_eq!(
        (state.objects[&island].zone, state.objects[&marneus].zone),
        (Zone::Exile, Zone::Exile),
        "reach: the Island card was exiled first, then Marneus Calgar"
    );
    assert_eq!(
        (
            tokens_named(state, P0, "Island"),
            tokens_named(state, P0, "Marneus Calgar"),
            tokens_of(state, P0)
        ),
        (1, 1, 2),
        "reach: a copy of the Island card, then a copy of Marneus Calgar"
    );
    assert_eq!(
        drawn, 1,
        "the copy of Marneus Calgar triggers for its own entry event only"
    );
}

/// T19 — CR 608.2f + CR 603.2c: Rat King, Verminister's "Return target creature card and all
/// other cards with the same name as that card from your graveyard to the battlefield tapped"
/// is one "return" on several cards, so they enter in one event. Satoru's "one or more other
/// nontoken creatures you control enter" triggers once for the two Grizzly Bears. The three
/// Rats sacrificed for the cost are Rat Colony cards; Rat King, itself a Rat, is not sacrificed.
#[test]
fn one_return_of_a_target_and_its_namesakes_is_one_entry_event() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Satoru, the Infiltrator", 2, 3, SATORU)
        .as_legendary()
        .with_subtypes(vec!["Human", "Ninja", "Rogue"]);
    let rat_king = scenario
        .add_creature_from_oracle(P0, "Rat King, Verminister", 1, 1, RAT_KING)
        .as_legendary()
        .with_subtypes(vec!["Rat", "Avatar"])
        .id();
    let rats = [(); 3].map(|()| {
        scenario
            .add_creature_from_oracle(P0, "Rat Colony", 2, 1, RAT_COLONY)
            .with_subtypes(vec!["Rat"])
            .id()
    });
    let bears = [(); 2].map(|()| {
        scenario
            .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
            .with_subtypes(vec!["Bear"])
            .id()
    });
    scenario.with_library_top(P0, &LIBRARY);
    let mut runner = scenario.build();
    let before = library_size(runner.state(), P0);

    runner
        .act(GameAction::ActivateAbility {
            source_id: rat_king,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("Rat King's ability is activated");
    for _ in 0..80 {
        let action = match &runner.state().waiting_for {
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears[0])),
            },
            WaitingFor::PayCost { .. } => GameAction::SelectCards {
                cards: rats.to_vec(),
            },
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OrderTriggers { triggers, .. } => GameAction::OrderTriggers {
                order: (0..triggers.len()).collect(),
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("the action is accepted");
    }

    let state = runner.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "reach: settled"
    );
    assert_eq!(
        (
            rats.map(|rat| state.objects[&rat].zone),
            state.objects[&rat_king].zone,
            state.objects[&rat_king].tapped
        ),
        ([Zone::Graveyard; 3], Zone::Battlefield, true),
        "reach: Rat King was tapped and the three Rat Colony cards were sacrificed"
    );
    assert_eq!(
        bears.map(|bear| (state.objects[&bear].zone, state.objects[&bear].tapped)),
        [(Zone::Battlefield, true); 2],
        "reach: the targeted Grizzly Bears and its namesake returned tapped"
    );
    assert_eq!(
        before - library_size(state, P0),
        1,
        "the two cards entered together: one trigger"
    );
}

/// T20 — CR 608.2f + CR 603.6a: Thwart the Grave's one "Return" puts Grizzly Bears and Satoru,
/// the Infiltrator onto the battlefield from the graveyard together: one event. For that event
/// "all permanents on the battlefield (including the newcomers) are checked", so Satoru, a
/// newcomer of it, triggers for it: "Satoru and/or one or more other nontoken creatures you
/// control enter" matches both cards, and neither was cast. One event, one trigger
/// (CR 603.2c): one draw. Satoru's is the only triggered ability on the board.
#[test]
fn a_newcomer_triggers_for_the_event_it_entered_in() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &LIBRARY);
    let bears = scenario
        .add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2)
        .with_subtypes(vec!["Bear"])
        .id();
    let satoru = scenario
        .add_creature_to_graveyard(P0, "Satoru, the Infiltrator", 2, 3)
        .from_oracle_text(SATORU)
        .as_legendary()
        .with_subtypes(vec!["Human", "Ninja", "Rogue"])
        .id();
    let thwart = scenario
        .add_spell_to_hand_from_oracle(P0, "Thwart the Grave", false, THWART_THE_GRAVE)
        .id();
    let mut runner = scenario.build();
    let drawn = cast_and_count_draws(&mut runner, thwart, &[bears, satoru]);
    let state = runner.state();
    assert!(
        state.stack.is_empty() && matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "reach: settled"
    );
    assert_eq!(
        [bears, satoru].map(|card| {
            let object = &state.objects[&card];
            (object.zone, object.controller)
        }),
        [(Zone::Battlefield, P0); 2],
        "reach: Grizzly Bears and Satoru returned under P0's control"
    );
    assert_eq!(
        state
            .objects
            .values()
            .filter(|o| o.zone == Zone::Battlefield)
            .count(),
        2,
        "reach: no other permanent is on the battlefield"
    );
    assert_eq!(
        drawn, 1,
        "the two cards entered together: Satoru triggers once"
    );
}
