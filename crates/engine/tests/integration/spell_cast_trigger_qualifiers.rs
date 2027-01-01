//! "Whenever [player] casts a [quality] spell [qualifier]" fires only for spells
//! that satisfy every printed word.
//!
//! Each test puts the printed permanent into play and casts real spells at it. The
//! one invented watcher is marked SYNTHETIC.
//! A spell that must not trigger it is cast in the same game as one that must,
//! so an ability that never fires cannot pass. The exception is Sapphire Collector,
//! whose cast trigger is left unparsed on purpose: its test checks only that the
//! trigger stays silent. A test marked CONTROL passed before the qualifiers were
//! read; every other one fails without them.

use engine::database::mtgjson::AtomicCard;
use engine::database::synthesis::build_oracle_face;
use engine::game::combat::AttackTarget;
use engine::game::conspiracy::record_secret_agenda_choices;
use engine::game::deck_loading::create_command_zone_card_from_card_face;
use engine::game::game_object::LinkedColor;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{ChoiceType, TargetRef};
use engine::types::actions::GameAction;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, CastingVariant, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{
    parse_mtgjson_mana_cost, ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit,
};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

// Verbatim Oracle text (MTGJSON).
const DIAMOND_MARE: &str = "As this creature enters, choose a color.\nWhenever you cast a spell of the chosen color, you gain 1 life.";
const CURSE_OF_WIZARDRY: &str = "As this enchantment enters, choose a color.\nWhenever a player casts a spell of the chosen color, that player loses 1 life.";
const SILVERQUILL_SILENCER: &str = "As this creature enters, choose a nonland card name.\nWhenever an opponent casts a spell with the chosen name, they lose 3 life and you draw a card.";
const DOUBLE_STROKE: &str = "Hidden agenda (Start the game with this conspiracy face down in the command zone and secretly choose a card name. You may turn this conspiracy face up any time and reveal that name.)\nWhenever you cast an instant or sorcery spell with the chosen name, you may copy it. You may choose new targets for the copy.";
const SPINEROCK_TYRANT: &str = "Flying\nWither (This deals damage to creatures in the form of -1/-1 counters.)\nWhenever you cast an instant or sorcery spell with a single target, you may copy it. If you do, those spells gain wither. You may choose new targets for the copy.";
const CIRCLE_OF_CONFINEMENT: &str = "When this enchantment enters, exile target creature an opponent controls with mana value 3 or less until this enchantment leaves the battlefield.\nWhenever an opponent casts a Vampire spell with the same name as a card exiled with this enchantment, you gain 2 life.";
const DRAGONLORD_KOLAGHAN: &str = "Flying, haste\nOther creatures you control have haste.\nWhenever an opponent casts a creature or planeswalker spell with the same name as a card in their graveyard, that player loses 10 life.";
const DON_ANDRES: &str = "Each creature you control but don't own gets +2/+2, has menace and deathtouch, and is a Pirate in addition to its other types.\nWhenever you cast a noncreature spell you don't own, create two tapped Treasure tokens.";
const IMPETUOUS_LOOTMONGER: &str = "First strike\nWhen this creature enters, discard a card, then heist target opponent's library.\nWhenever you cast a spell you don't own, create a tapped Treasure token.";
const HOSTAGE_TAKER: &str = "When this creature enters, exile another target creature or artifact until this creature leaves the battlefield. You may cast that card for as long as it remains exiled, and mana of any type can be spent to cast that spell.";
const DIRE_FLEET_DAREDEVIL: &str = "First strike\nWhen this creature enters, exile target instant or sorcery card from an opponent's graveyard. You may cast it this turn, and mana of any type can be spent to cast that spell. If that spell would be put into a graveyard, exile it instead.";
const AERIAL_EXTORTIONIST: &str = "Flying\nWhenever this creature enters or deals combat damage to a player, exile up to one target nonland permanent. For as long as that card remains exiled, its owner may cast it.\nWhenever another player casts a spell from anywhere other than their hand, draw a card.";
const VEGA: &str =
    "Flying\nWhenever you cast a spell from anywhere other than your hand, draw a card.";
const INVOCATION_OF_THE_FOUNDERS: &str = "Whenever you cast an instant or sorcery spell from your hand, you may copy that spell. You may choose new targets for the copy.";
const SILENT_BLADE_ONI: &str = "Ninjutsu {4}{U}{B} ({4}{U}{B}, Return an unblocked attacker you control to hand: Put this card onto the battlefield from your hand tapped and attacking.)\nWhenever this creature deals combat damage to a player, look at that player's hand. You may cast a spell from among those cards without paying its mana cost.";
const ISOCHRON_SCEPTER: &str = "Imprint — When this artifact enters, you may exile an instant card with mana value 2 or less from your hand.\n{2}, {T}: You may copy the exiled card. If you do, you may cast the copy without paying its mana cost.";
const LUCKY_CLOVER: &str = "Whenever you cast an Adventure instant or sorcery spell, copy it. You may choose new targets for the copy.";
const SAPPHIRE_COLLECTOR: &str = "Prowess\nWhen you cast your second noncreature spell in a turn, conjure a card named Mox Sapphire into your hand. This ability triggers only once.\n{2}{U}: Target instant or sorcery card in your graveyard gains flashback until end of turn. The flashback cost is equal to its mana cost.";
const SEVINNE: &str = "Prevent all damage that would be dealt to Sevinne.\nWhenever you cast your first instant or sorcery spell from your graveyard each turn, copy that spell. You may choose new targets for the copy.";
const THINK_TWICE: &str = "Draw a card.\nFlashback {2}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const REACH_THROUGH_MISTS: &str = "Draw a card.";
const DIVINATION: &str = "Draw two cards.";
const GUTTERSNIPE: &str =
    "Whenever you cast an instant or sorcery spell, this creature deals 2 damage to each opponent.";
const SEEDS_OF_STRENGTH: &str = "Target creature gets +1/+1 until end of turn.\nTarget creature gets +1/+1 until end of turn.\nTarget creature gets +1/+1 until end of turn.";
const RABID_BITE: &str = "Target creature you control deals damage equal to its power to target creature you don't control.";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const SHOCK: &str = "Shock deals 2 damage to any target.";

// SYNTHETIC. "Casts a[n ...] card" is the wording of Spellweaver Helix, whose name
// comparison is unparsed, and of Eye of the Storm, whose effect is misparsed.
const CARD_WATCHER: &str = "Whenever a player casts an instant or sorcery card, you gain 1 life.";

fn new_game() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        scenario.with_library_top(player, &["Lib 1", "Lib 2", "Lib 3", "Lib 4"]);
    }
    scenario
}

/// A creature card with no rules text, in `player`'s hand.
fn creature_card(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    cost: &str,
) -> ObjectId {
    scenario
        .add_creature_to_hand(player, name, 2, 2)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

fn instant_card(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    cost: &str,
    text: &str,
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(player, name, true, text)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id()
}

/// Gives `caster` exactly the mana that pays `spell`'s printed cost.
fn fund(runner: &mut GameRunner, caster: PlayerId, spell: ObjectId) {
    let cost = runner.state().objects[&spell].mana_cost.clone();
    fund_cost(runner, caster, cost);
}

fn fund_cost(runner: &mut GameRunner, caster: PlayerId, cost: ManaCost) {
    let ManaCost::Cost { shards, generic } = cost else {
        return;
    };
    let mut units = vec![ManaType::Colorless; generic as usize];
    units.extend(shards.iter().map(|shard| match shard {
        ManaCostShard::White => ManaType::White,
        ManaCostShard::Blue => ManaType::Blue,
        ManaCostShard::Black => ManaType::Black,
        ManaCostShard::Red => ManaType::Red,
        ManaCostShard::Green => ManaType::Green,
        other => panic!("no test card prints {other:?}"),
    }));
    for unit in units {
        let _ = runner
            .state_mut()
            .add_mana_to_pool(caster, ManaUnit::new(unit, ObjectId(0), false, vec![]));
    }
}

/// Pays for `spell`, puts it on the stack with `targets` in written order, and
/// returns how many abilities of `watcher` triggered on the cast.
fn cast(
    runner: &mut GameRunner,
    caster: PlayerId,
    spell: ObjectId,
    targets: &[TargetRef],
    watcher: ObjectId,
) -> usize {
    fund(runner, caster, spell);
    let mut announced = runner.cast(spell);
    for target in targets {
        announced = match target {
            TargetRef::Object(object) => announced.target_object(*object),
            TargetRef::Player(player) => announced.target_player(*player),
        };
    }
    announced.commit();
    assert!(
        runner.state().stack.iter().any(|entry| entry.id == spell),
        "the spell was cast"
    );
    triggered(runner, watcher)
}

/// How many abilities of `watcher` are on the stack.
fn triggered(runner: &GameRunner, watcher: ObjectId) -> usize {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.id != watcher && entry.source_id == watcher)
        .count()
}

/// Resolves the whole stack. Takes every "you may" and keeps a copy's targets.
fn resolve_all(runner: &mut GameRunner) {
    for _ in 0..80 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("take the offer");
            }
            WaitingFor::CopyRetarget { .. } => {
                runner
                    .act(GameAction::KeepAllCopyTargets)
                    .expect("keep the copy's targets");
            }
            other => panic!("unexpected prompt {other:?}"),
        }
    }
    panic!("the stack never emptied");
}

/// Casts `permanent` for P0 and answers its as-enters choice with `answer`.
fn cast_choosing(runner: &mut GameRunner, permanent: ObjectId, answer: &str) {
    fund(runner, P0, permanent);
    runner.cast(permanent).commit();
    for _ in 0..20 {
        match &runner.state().waiting_for {
            WaitingFor::NamedChoice {
                choice_type: ChoiceType::Color { .. } | ChoiceType::CardName { .. },
                ..
            } => {
                runner
                    .act(GameAction::ChooseOption {
                        choice: answer.to_string(),
                    })
                    .expect("a legal choice");
                assert_eq!(runner.state().objects[&permanent].zone, Zone::Battlefield);
                return;
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("expected the as-enters choice, got {other:?}"),
        }
    }
    panic!("the as-enters choice never opened");
}

/// Makes it `player`'s main phase with priority.
fn give_turn(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.active_player = player;
    state.priority_player = player;
    state.phase = Phase::PreCombatMain;
    state.waiting_for = WaitingFor::Priority { player };
}

fn treasures(runner: &GameRunner) -> usize {
    runner
        .battlefield_names()
        .iter()
        .filter(|name| *name == "Treasure Token")
        .count()
}

/// CR 105.2 + CR 607.2d: only a spell that is the colour chosen for this Diamond
/// Mare counts.
#[test]
fn diamond_mare_counts_only_spells_of_the_chosen_color() {
    let mut scenario = new_game();
    let mare = scenario
        .add_creature_to_hand_from_oracle(P0, "Diamond Mare", 1, 3, DIAMOND_MARE)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    let red = creature_card(&mut scenario, P0, "Raging Goblin", "{R}");
    let green = creature_card(&mut scenario, P0, "Llanowar Elves", "{G}");
    let mut runner = scenario.build();
    cast_choosing(&mut runner, mare, "Green");

    assert_eq!(cast(&mut runner, P0, red, &[], mare), 0);
    resolve_all(&mut runner);
    assert_eq!(runner.life(P0), 20, "a red spell gains no life");

    assert_eq!(cast(&mut runner, P0, green, &[], mare), 1);
    resolve_all(&mut runner);
    assert_eq!(runner.life(P0), 21, "a green spell gains 1 life");
}

/// CR 607.2d: with no colour chosen there is no chosen colour to match, and a
/// colourless spell does not match "none". This Mare starts on the battlefield, so
/// it never made the choice; `chosen_color_cast_triggers` plays that out with Dress
/// Down.
#[test]
fn diamond_mare_without_a_chosen_color_never_triggers() {
    let mut scenario = new_game();
    let mare = scenario
        .add_creature_from_oracle(P0, "Diamond Mare", 1, 3, DIAMOND_MARE)
        .as_artifact_creature()
        .id();
    let colorless = creature_card(&mut scenario, P0, "Memnite", "{0}");
    let green = creature_card(&mut scenario, P0, "Llanowar Elves", "{G}");
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&mare].linked_color,
        LinkedColor::Undefined
    );

    assert_eq!(cast(&mut runner, P0, colorless, &[], mare), 0);
    resolve_all(&mut runner);
    assert_eq!(runner.life(P0), 20);

    let object = runner
        .state_mut()
        .objects
        .get_mut(&mare)
        .expect("Diamond Mare");
    object.linked_color = LinkedColor::Chosen {
        color: ManaColor::Green,
        set: object.characteristic_set(),
    };
    assert_eq!(cast(&mut runner, P0, green, &[], mare), 1);
    resolve_all(&mut runner);
    assert_eq!(runner.life(P0), 21);
}

/// CR 603.2: "a player" includes the player who controls Curse of Wizardry; that
/// first cast also triggered before the qualifiers were read. The second one fails
/// without them: a spell of another colour costs its caster nothing.
#[test]
fn curse_of_wizardry_hits_its_controller_for_the_chosen_color_only() {
    let mut scenario = new_game();
    let curse = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Curse of Wizardry", CURSE_OF_WIZARDRY)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}{B}"))
        .id();
    let black = creature_card(&mut scenario, P0, "Vampire Interloper", "{1}{B}");
    let green = creature_card(&mut scenario, P0, "Grizzly Bears", "{1}{G}");
    let mut runner = scenario.build();
    cast_choosing(&mut runner, curse, "Black");

    assert_eq!(cast(&mut runner, P0, black, &[], curse), 1);
    resolve_all(&mut runner);
    assert_eq!(
        runner.life(P0),
        19,
        "the controller's own black spell counts"
    );

    assert_eq!(cast(&mut runner, P0, green, &[], curse), 0);
    resolve_all(&mut runner);
    assert_eq!(runner.life(P0), 19, "a green spell costs nothing");
}

/// CR 201.2a + CR 607.2d: only a spell with the name chosen for this Silencer counts.
#[test]
fn silverquill_silencer_punishes_only_the_named_spell() {
    let mut scenario = new_game();
    let silencer = scenario
        .add_creature_to_hand_from_oracle(P0, "Silverquill Silencer", 3, 2, SILVERQUILL_SILENCER)
        .with_mana_cost(parse_mtgjson_mana_cost("{W}{B}"))
        .id();
    let bolt = instant_card(&mut scenario, P1, "Lightning Bolt", "{R}", LIGHTNING_BOLT);
    let shock = instant_card(&mut scenario, P1, "Shock", "{R}", SHOCK);
    let mut runner = scenario.build();
    runner.state_mut().all_card_names = ["Lightning Bolt", "Shock"].map(str::to_string).into();
    cast_choosing(&mut runner, silencer, "Shock");
    let hand = |runner: &GameRunner| runner.state().players[0].hand.len();
    let hand_before = hand(&runner);

    runner.act(GameAction::PassPriority).expect("pass to P1");
    let at_p0 = [TargetRef::Player(P0)];
    assert_eq!(cast(&mut runner, P1, bolt, &at_p0, silencer), 0);
    resolve_all(&mut runner);
    assert_eq!((runner.life(P0), runner.life(P1)), (17, 20));
    assert_eq!(hand(&runner), hand_before, "another name draws nothing");

    runner.act(GameAction::PassPriority).expect("pass to P1");
    assert_eq!(cast(&mut runner, P1, shock, &at_p0, silencer), 1);
    resolve_all(&mut runner);
    assert_eq!((runner.life(P0), runner.life(P1)), (15, 17));
    assert_eq!(
        hand(&runner),
        hand_before + 1,
        "the named spell draws a card"
    );
}

/// CR 702.106c + CR 201.2a: the chosen name restricts an instant as well as a
/// sorcery. The name is chosen secretly and revealed through the engine's
/// hidden-agenda actions.
#[test]
fn double_stroke_copies_only_the_named_instant() {
    let mut scenario = new_game();
    let bolt = instant_card(&mut scenario, P0, "Lightning Bolt", "{R}", LIGHTNING_BOLT);
    let shock = instant_card(&mut scenario, P0, "Shock", "{R}", SHOCK);
    let mut runner = scenario.build();
    let card: AtomicCard = serde_json::from_value(serde_json::json!({
        "name": "Double Stroke",
        "colors": [],
        "colorIdentity": [],
        "text": DOUBLE_STROKE,
        "layout": "normal",
        "type": "Conspiracy",
        "types": ["Conspiracy"],
        "keywords": ["Hidden agenda"],
        "manaValue": 0.0,
        "identifiers": {},
    }))
    .expect("an MTGJSON card");
    let stroke = create_command_zone_card_from_card_face(
        runner.state_mut(),
        &build_oracle_face(&card, None),
        None,
        P0,
    );
    runner.state_mut().all_card_names = ["Lightning Bolt", "Shock"].map(str::to_string).into();
    record_secret_agenda_choices(runner.state_mut(), stroke, P0, vec!["Shock".to_string()])
        .expect("a legal secret name");
    runner
        .act(GameAction::TurnFaceUp {
            object_id: stroke,
            x: Some(0),
        })
        .expect("reveal the agenda");

    let at_p1 = [TargetRef::Player(P1)];
    assert_eq!(cast(&mut runner, P0, bolt, &at_p1, stroke), 0);
    resolve_all(&mut runner);
    assert_eq!(
        runner.life(P1),
        17,
        "an instant with another name: one Bolt"
    );

    assert_eq!(cast(&mut runner, P0, shock, &at_p1, stroke), 1);
    resolve_all(&mut runner);
    assert_eq!(runner.life(P1), 13, "the named instant: Shock and its copy");
}

/// CR 115.9a: "a single target" counts every time a target was chosen, so one
/// creature chosen three times is three targets.
#[test]
fn spinerock_tyrant_counts_targets_chosen_not_objects_targeted() {
    let mut scenario = new_game();
    let tyrant = scenario
        .add_creature_from_oracle(P0, "Spinerock Tyrant", 6, 6, SPINEROCK_TYRANT)
        .id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let seeds = instant_card(
        &mut scenario,
        P0,
        "Seeds of Strength",
        "{G}{W}",
        SEEDS_OF_STRENGTH,
    );
    let bite = scenario
        .add_spell_to_hand_from_oracle(P0, "Rabid Bite", false, RABID_BITE)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    let bolt = instant_card(&mut scenario, P0, "Lightning Bolt", "{R}", LIGHTNING_BOLT);
    let mut runner = scenario.build();

    let two = [TargetRef::Object(bears), TargetRef::Object(giant)];
    assert_eq!(cast(&mut runner, P0, bite, &two, tyrant), 0, "two targets");
    resolve_all(&mut runner);

    let same = vec![TargetRef::Object(bears); 3];
    assert_eq!(
        cast(&mut runner, P0, seeds, &same, tyrant),
        0,
        "the same creature three times"
    );
    resolve_all(&mut runner);

    let one = [TargetRef::Player(P1)];
    assert_eq!(cast(&mut runner, P0, bolt, &one, tyrant), 1, "one target");
    resolve_all(&mut runner);
    assert_eq!(runner.life(P1), 14, "Bolt and its copy");
}

/// CR 201.2a: the Vampire spell must share its name with the card this Circle
/// of Confinement exiled.
#[test]
fn circle_of_confinement_needs_the_exiled_cards_name() {
    let mut scenario = new_game();
    let circle = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Circle of Confinement", CIRCLE_OF_CONFINEMENT)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
        .id();
    let vampire = |builder: &mut engine::game::scenario::CardBuilder<'_>, cost: &str| {
        builder
            .with_mana_cost(parse_mtgjson_mana_cost(cost))
            .with_subtypes(vec!["Vampire"])
            .id()
    };
    let exiled = vampire(
        &mut scenario.add_creature(P1, "Vampire Nighthawk", 2, 3),
        "{1}{B}{B}",
    );
    let other = vampire(
        &mut scenario.add_creature_to_hand(P1, "Vampire Interloper", 2, 1),
        "{1}{B}",
    );
    let same = vampire(
        &mut scenario.add_creature_to_hand(P1, "Vampire Nighthawk", 2, 3),
        "{1}{B}{B}",
    );
    let mut runner = scenario.build();
    fund(&mut runner, P0, circle);
    runner.cast(circle).target_object(exiled).resolve();
    assert_eq!(runner.state().objects[&exiled].zone, Zone::Exile);
    give_turn(&mut runner, P1);

    assert_eq!(cast(&mut runner, P1, other, &[], circle), 0);
    resolve_all(&mut runner);
    assert_eq!(runner.life(P0), 20, "a Vampire with another name");

    assert_eq!(cast(&mut runner, P1, same, &[], circle), 1);
    resolve_all(&mut runner);
    assert_eq!(runner.life(P0), 22, "the exiled card's name");
}

/// CR 603.2 + CR 201.2a: "their graveyard" is the caster's. A card with the same
/// name in the graveyard of Dragonlord Kolaghan's controller does not count.
#[test]
fn dragonlord_kolaghan_looks_only_in_the_casters_graveyard() {
    let mut scenario = new_game();
    let kolaghan = scenario
        .add_creature_from_oracle(P0, "Dragonlord Kolaghan", 6, 5, DRAGONLORD_KOLAGHAN)
        .id();
    scenario.with_graveyard(P0, &["Grizzly Bears"]);
    scenario.with_graveyard(P1, &["Hill Giant"]);
    let bears = creature_card(&mut scenario, P1, "Grizzly Bears", "{1}{G}");
    let giant = creature_card(&mut scenario, P1, "Hill Giant", "{3}{R}");
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);

    assert_eq!(cast(&mut runner, P1, bears, &[], kolaghan), 0);
    resolve_all(&mut runner);
    assert_eq!(runner.life(P1), 20, "the name is in the other graveyard");

    assert_eq!(cast(&mut runner, P1, giant, &[], kolaghan), 1);
    resolve_all(&mut runner);
    assert_eq!(runner.life(P1), 10, "the name is in the caster's graveyard");
}

/// P0 controls `watcher` and has cast Dire Fleet Daredevil and Hostage Taker, so
/// P0 may cast P1's Lightning Bolt and P1's Grizzly Bears from exile.
struct UnownedSpells {
    runner: GameRunner,
    watcher: ObjectId,
    their_bolt: ObjectId,
    their_bears: ObjectId,
    own_bolt: ObjectId,
}

fn unowned_spells(name: &str, text: &str) -> UnownedSpells {
    let mut scenario = new_game();
    let watcher = scenario.add_creature_from_oracle(P0, name, 2, 2, text).id();
    let their_bears = scenario
        .add_creature(P1, "Grizzly Bears", 2, 2)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    let their_bolt = scenario
        .add_spell_to_graveyard(P1, "Lightning Bolt", true)
        .from_oracle_text(LIGHTNING_BOLT)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .id();
    let own_bolt = instant_card(&mut scenario, P0, "Lightning Bolt", "{R}", LIGHTNING_BOLT);
    let daredevil = scenario
        .add_creature_to_hand_from_oracle(P0, "Dire Fleet Daredevil", 2, 1, DIRE_FLEET_DAREDEVIL)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{R}"))
        .id();
    let taker = scenario
        .add_creature_to_hand_from_oracle(P0, "Hostage Taker", 2, 3, HOSTAGE_TAKER)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{B}"))
        .id();
    let mut runner = scenario.build();
    for (thief, stolen) in [(daredevil, their_bolt), (taker, their_bears)] {
        fund(&mut runner, P0, thief);
        runner.cast(thief).target_object(stolen).resolve();
        let object = &runner.state().objects[&stolen];
        assert_eq!((object.zone, object.owner), (Zone::Exile, P1));
    }
    assert_eq!(treasures(&runner), 0, "P0 owns both thieves");
    UnownedSpells {
        runner,
        watcher,
        their_bolt,
        their_bears,
        own_bolt,
    }
}

/// CR 108.3: both halves of "a noncreature spell you don't own" must hold.
#[test]
fn don_andres_needs_a_noncreature_spell_you_dont_own() {
    let UnownedSpells {
        mut runner,
        watcher,
        their_bolt,
        their_bears,
        own_bolt,
    } = unowned_spells("Don Andres, the Renegade", DON_ANDRES);
    let at_p1 = [TargetRef::Player(P1)];

    assert_eq!(cast(&mut runner, P0, their_bears, &[], watcher), 0);
    resolve_all(&mut runner);
    assert_eq!(treasures(&runner), 0, "an unowned creature spell");

    assert_eq!(cast(&mut runner, P0, own_bolt, &at_p1, watcher), 0);
    resolve_all(&mut runner);
    assert_eq!(treasures(&runner), 0, "an owned noncreature spell");

    assert_eq!(cast(&mut runner, P0, their_bolt, &at_p1, watcher), 1);
    resolve_all(&mut runner);
    assert_eq!(treasures(&runner), 2, "an unowned noncreature spell");
}

/// CR 108.3: the bare form watches ownership alone. CONTROL.
#[test]
fn impetuous_lootmonger_watches_only_ownership() {
    let UnownedSpells {
        mut runner,
        watcher,
        their_bolt,
        their_bears,
        own_bolt,
    } = unowned_spells("Impetuous Lootmonger", IMPETUOUS_LOOTMONGER);
    let at_p1 = [TargetRef::Player(P1)];

    assert_eq!(cast(&mut runner, P0, own_bolt, &at_p1, watcher), 0);
    resolve_all(&mut runner);
    assert_eq!(treasures(&runner), 0, "an owned spell");

    for (made, (spell, targets)) in (1..).zip([(their_bolt, &at_p1[..]), (their_bears, &[])]) {
        assert_eq!(cast(&mut runner, P0, spell, targets, watcher), 1);
        resolve_all(&mut runner);
        assert_eq!(treasures(&runner), made, "an unowned spell");
    }
}

/// CR 102.1 + CR 102.3: "another player" is everyone but Aerial Extortionist's
/// controller, a teammate included. Each player flashes back their own Think Twice.
#[test]
fn aerial_extortionist_ignores_only_its_own_controller() {
    let teammate = P1;
    let opponent = PlayerId(2);
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let extortionist = scenario
        .add_creature_from_oracle(P0, "Aerial Extortionist", 4, 3, AERIAL_EXTORTIONIST)
        .id();
    let spells = [(P0, 0), (teammate, 1), (opponent, 1)].map(|(player, expected)| {
        scenario.with_library_top(player, &["Lib 1", "Lib 2", "Lib 3", "Lib 4"]);
        let spell = scenario
            .add_spell_to_graveyard(player, "Think Twice", true)
            .from_oracle_text_with_keywords(&["Flashback"], THINK_TWICE)
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}"))
            .id();
        (player, spell, expected)
    });
    let mut runner = scenario.build();

    for (player, spell, expected) in spells {
        give_turn(&mut runner, player);
        // The flashback cost is one more than the printed cost `cast` pays for.
        fund_cost(&mut runner, player, parse_mtgjson_mana_cost("{1}"));
        assert_eq!(
            cast(&mut runner, player, spell, &[], extortionist),
            expected,
            "{player:?}"
        );
        resolve_all(&mut runner);
    }
    assert_eq!(
        runner.state().players[0].hand.len(),
        3,
        "P0's own Think Twice and one card for each other player's"
    );
}

/// CR 400.1 + CR 400.3: "your hand" and "their hand" are the caster's own. Silent-Blade
/// Oni lets P0 cast a card from P1's hand, which is somewhere other than P0's hand.
#[test]
fn a_spell_cast_from_another_players_hand_is_not_from_the_casters_hand() {
    let mut scenario = new_game();
    let oni = scenario
        .add_creature_from_oracle(P0, "Silent-Blade Oni", 6, 5, SILENT_BLADE_ONI)
        .id();
    let vega = scenario
        .add_creature_from_oracle(P0, "Vega, the Watcher", 2, 2, VEGA)
        .id();
    let invocation = scenario
        .add_enchantment_from_oracle(P0, "Invocation of the Founders", INVOCATION_OF_THE_FOUNDERS)
        .id();
    let extortionist = scenario
        .add_creature_from_oracle(P1, "Aerial Extortionist", 4, 3, AERIAL_EXTORTIONIST)
        .id();
    let [own, theirs] = [P0, P1].map(|player| {
        instant_card(
            &mut scenario,
            player,
            "Reach Through Mists",
            "{U}",
            REACH_THROUGH_MISTS,
        )
    });
    let mut runner = scenario.build();
    let watchers = [vega, extortionist, invocation];
    let hands = |runner: &GameRunner| [0, 1].map(|p| runner.state().players[p].hand.len());

    cast(&mut runner, P0, own, &[], vega);
    assert_eq!(
        watchers.map(|watcher| triggered(&runner, watcher)),
        [0, 0, 1],
        "cast from P0's own hand"
    );
    resolve_all(&mut runner);
    assert_eq!(hands(&runner), [2, 1], "P0's spell and its copy each draw");

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(oni, AttackTarget::Player(P1))])
        .expect("attack with the Oni");
    while !matches!(
        runner.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ) {
        match runner.state().waiting_for.clone() {
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("no blocks");
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            other => panic!("expected the Oni's offer, got {other:?}"),
        }
    }
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("take the Oni's offer");
    runner
        .act(GameAction::SelectCards {
            cards: vec![theirs],
        })
        .expect("cast the card in P1's hand");
    let entry = runner
        .state()
        .stack
        .iter()
        .find(|entry| entry.id == theirs)
        .expect("the spell was cast");
    assert_eq!(entry.controller, P0);
    assert_eq!(runner.state().objects[&theirs].owner, P1);
    assert_eq!(
        watchers.map(|watcher| triggered(&runner, watcher)),
        [1, 1, 0],
        "cast from P1's hand"
    );
    resolve_all(&mut runner);
    assert_eq!(
        hands(&runner),
        [4, 1],
        "P0 draws for the spell and Vega, P1 for the Extortionist"
    );
}

/// CR 108.2 + CR 707.12: "casts an instant or sorcery card" needs a card. The copy
/// Isochron Scepter casts is an instant spell (Guttersnipe sees it) and not a card.
#[test]
fn a_cast_card_trigger_ignores_a_cast_copy() {
    let mut scenario = new_game();
    let watcher = scenario
        .add_artifact_from_oracle(P0, "Synthetic Watcher", CARD_WATCHER)
        .id();
    let guttersnipe = scenario
        .add_creature_from_oracle(P0, "Guttersnipe", 2, 2, GUTTERSNIPE)
        .id();
    let scepter = scenario
        .add_artifact_to_hand_from_oracle(P0, "Isochron Scepter", ISOCHRON_SCEPTER)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}"))
        .id();
    let mists = instant_card(
        &mut scenario,
        P0,
        "Reach Through Mists",
        "{U}",
        REACH_THROUGH_MISTS,
    );
    let bolt = instant_card(&mut scenario, P1, "Lightning Bolt", "{R}", LIGHTNING_BOLT);
    let mut runner = scenario.build();

    fund(&mut runner, P0, scepter);
    runner.cast(scepter).commit();
    resolve_all(&mut runner);
    assert_eq!(
        runner.state().objects[&mists].zone,
        Zone::Exile,
        "imprinted"
    );

    fund_cost(&mut runner, P0, parse_mtgjson_mana_cost("{2}"));
    runner
        .act(GameAction::ActivateAbility {
            source_id: scepter,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Isochron Scepter");
    while triggered(&runner, guttersnipe) == 0 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority");
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("copy the card and cast the copy");
            }
            other => panic!("only Guttersnipe sees the copy: {other:?}"),
        }
    }
    assert_eq!(triggered(&runner, watcher), 0, "a cast copy is not a card");
    resolve_all(&mut runner);
    assert_eq!(runner.life(P1), 18, "Guttersnipe saw the copy");
    assert_eq!(runner.life(P0), 20, "no life for the copy");

    give_turn(&mut runner, P1);
    let at_p0 = [TargetRef::Player(P0)];
    assert_eq!(cast(&mut runner, P1, bolt, &at_p0, watcher), 1, "a card");
    resolve_all(&mut runner);
    assert_eq!(runner.life(P0), 18, "3 damage from the bolt, 1 life gained");
}

/// CR 205.3k: "Adventure" restricts sorceries as well as instants. Heart's Desire is
/// the Adventure sorcery of Lovestruck Beast.
#[test]
fn lucky_clover_copies_only_adventure_sorceries() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = new_game();
    let clover = scenario
        .add_artifact_from_oracle(P0, "Lucky Clover", LUCKY_CLOVER)
        .id();
    let divination = scenario
        .add_spell_to_hand_from_oracle(P0, "Divination", false, DIVINATION)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}"))
        .id();
    let beast = scenario.add_real_card(P0, "Lovestruck Beast", Zone::Hand, db);
    let mut runner = scenario.build();

    assert_eq!(cast(&mut runner, P0, divination, &[], clover), 0);
    resolve_all(&mut runner);

    fund_cost(&mut runner, P0, parse_mtgjson_mana_cost("{G}"));
    runner.cast(beast).adventure_face(false).commit();
    assert_eq!(triggered(&runner, clover), 1);
    resolve_all(&mut runner);
    let humans = runner.battlefield_names();
    assert_eq!(
        humans.iter().filter(|name| *name == "Human Token").count(),
        2,
        "Heart's Desire and its copy: {humans:?}"
    );
}

/// CR 601.2a: the origin is where the spell was cast from, although it is on the
/// stack when Sevinne checks it. A cast from hand is not the first one from the
/// graveyard, and a second one from the graveyard is not copied.
#[test]
fn sevinne_copies_only_the_first_spell_cast_from_the_graveyard() {
    let db = shared_card_db().expect("integration fixture");
    let mut scenario = new_game();
    let sevinne = scenario
        .add_creature_from_oracle(P0, "Sevinne, the Chronoclasm", 2, 2, SEVINNE)
        .id();
    let mists = instant_card(
        &mut scenario,
        P0,
        "Reach Through Mists",
        "{U}",
        REACH_THROUGH_MISTS,
    );
    let flashbacks =
        [(); 2].map(|()| scenario.add_real_card(P0, "Think Twice", Zone::Graveyard, db));
    let mut runner = scenario.build();

    assert_eq!(cast(&mut runner, P0, mists, &[], sevinne), 0, "from hand");
    resolve_all(&mut runner);

    for (spell, copies) in flashbacks.into_iter().zip([1, 0]) {
        let hand = runner.state().players[P0.0 as usize].hand.len();
        fund_cost(&mut runner, P0, parse_mtgjson_mana_cost("{2}{U}"));
        runner
            .cast(spell)
            .casting_variant(CastingVariant::Flashback)
            .commit();
        assert_eq!(triggered(&runner, sevinne), copies);
        resolve_all(&mut runner);
        assert_eq!(
            runner.state().players[P0.0 as usize].hand.len(),
            hand + 1 + copies,
            "the spell and each copy draw a card"
        );
    }
}

/// CR 603.2: Sapphire Collector prints an ordinal and a limit, which the engine can't
/// hold together. It must stay silent, not fire on the first noncreature spell.
#[test]
fn sapphire_collector_does_not_fire_on_the_first_spell() {
    let mut scenario = new_game();
    let collector = scenario
        .add_creature_from_oracle(P0, "Sapphire Collector", 2, 3, SAPPHIRE_COLLECTOR)
        .id();
    let first = instant_card(
        &mut scenario,
        P0,
        "Reach Through Mists",
        "{U}",
        REACH_THROUGH_MISTS,
    );
    let mut runner = scenario.build();
    assert_eq!(
        cast(&mut runner, P0, first, &[], collector),
        1,
        "prowess alone"
    );
}
