//! phase#12630: "This creature gains indestructible until end of turn. Tap it."
//!
//! CR 608.2c: instructions are followed in order, and "it" in the tap names the
//! source the grant named. Every board has three players, a creature of another
//! player and a second creature of the controller, which must stay untouched.

use engine::game::game_object::BackFaceData;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const DREAM_TRAWLER: &str = "Flying, lifelink\nWhenever you draw a card, this creature gets +1/+0 until end of turn.\nWhenever this creature attacks, draw a card.\nDiscard a card: This creature gains hexproof until end of turn. Tap it.";
const WITCH_KING: &str = "Flying\nWhenever one or more creatures deal combat damage to you, each opponent sacrifices a creature of their choice that dealt combat damage to you this turn. The Ring tempts you.\nDiscard a card: Witch-king of Angmar gains indestructible until end of turn. Tap him.";
const ICEHIDE_TROLL: &str = "{S}{S}: This creature gets +2/+0 and gains indestructible until end of turn. Tap it. (Damage and effects that say \"destroy\" don't destroy it. {S} can be paid with one mana from a snow source.)";
const HOMARID_WARRIOR: &str = "{U}: This creature gains shroud until end of turn and doesn't untap during your next untap step. Tap it. (A creature with shroud can't be the target of spells or abilities.)";
const BLOODSWORN_SQUIRE: &str = "{1}{B}, Discard a card: This creature gains indestructible until end of turn. Tap it. Then if there are four or more creature cards in your graveyard, transform this creature. (Damage and effects that say \"destroy\" don't destroy it.)";
const IMMERSTURM_PREDATOR: &str = "Flying\nWhenever this creature becomes tapped, exile up to one target card from a graveyard and put a +1/+1 counter on this creature.\nSacrifice another creature: This creature gains indestructible until end of turn. Tap it.";
const CLOUDSHIFT: &str = "Exile target creature you control, then return that card to the battlefield under your control.";
const RAY_OF_COMMAND: &str = "Untap target creature an opponent controls and gain control of it until end of turn. That creature gains haste until end of turn. When you lose control of the creature, tap it.";
const GYOME: &str = "Trample\nAt the beginning of your end step, create a number of Food tokens equal to the number of nontoken creatures you had enter the battlefield under your control this turn.\n{1}, Sacrifice a Food: Target creature gains indestructible until end of turn. Tap it.";
const TYVAR_KELL: &str = "Elves you control have \"{T}: Add {B}.\"\n[+1]: Put a +1/+1 counter on up to one target Elf. Untap it. It gains deathtouch until end of turn.\n[0]: Create a 1/1 green Elf Warrior creature token.\n[−6]: You get an emblem with \"Whenever you cast an Elf spell, it gains haste until end of turn and you draw two cards.\"";

struct Bystanders {
    theirs: ObjectId,
    mine: ObjectId,
}

impl Bystanders {
    fn assert_untouched(&self, runner: &GameRunner) {
        for id in [self.theirs, self.mine] {
            let obj = &runner.state().objects[&id];
            assert_eq!(obj.zone, Zone::Battlefield);
            assert!(!obj.tapped, "bystander {} was tapped", obj.name);
            assert!(obj.counters(Reader::Outside).is_empty());
        }
    }
}

fn board() -> (GameScenario, Bystanders) {
    let mut scenario = GameScenario::new_n_player(3, 12630);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        scenario.with_library_top(player, &["Forest"; 6]);
    }
    let theirs = scenario.add_creature(P1, "Opposing Bear", 2, 2).id();
    let mine = scenario.add_creature(P0, "Friendly Bear", 2, 2).id();
    (scenario, Bystanders { theirs, mine })
}

fn discard_fodder(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .id()
}

fn mana(color: ManaType, snow: bool) -> ManaUnit {
    ManaUnit::new(color, ObjectId(0), snow, vec![])
}

fn costed_ability(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|a| a.cost.is_some())
        .expect("the source has a costed activated ability")
}

/// Put `source`'s ability on the stack, paying any object cost with `picks`
/// and answering any target prompt with `target`, and stop there.
fn announce(
    runner: &mut GameRunner,
    source: ObjectId,
    index: usize,
    picks: &[ObjectId],
    target: Option<ObjectId>,
) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activation is accepted");
    for _ in 0..8 {
        let action = match &runner.state().waiting_for {
            WaitingFor::PayCost { .. } => GameAction::SelectCards {
                cards: picks.to_vec(),
            },
            WaitingFor::TargetSelection { .. } => GameAction::ChooseTarget {
                target: target.map(TargetRef::Object),
            },
            WaitingFor::Priority { .. } => break,
            other => panic!("unexpected prompt while activating: {other:?}"),
        };
        runner.act(action).expect("the announcement step is legal");
    }
    assert_eq!(runner.state().stack.len(), 1, "the ability is on the stack");
}

/// Resolve the whole stack, choosing no target for an "up to one" trigger, and
/// check that the active player receives priority.
fn resolve_all(runner: &mut GameRunner) {
    for _ in 0..40 {
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::TriggerTargetSelection { .. } | WaitingFor::TargetSelection { .. } => {
                GameAction::ChooseTarget { target: None }
            }
            other => panic!("unexpected prompt while resolving: {other:?}"),
        };
        runner.act(action).expect("the resolution step is legal");
    }
    assert!(runner.state().stack.is_empty());
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "expected the active player's priority, got {:?}",
        runner.state().waiting_for
    );
}

fn activate(runner: &mut GameRunner, source: ObjectId, picks: &[ObjectId]) {
    let index = costed_ability(runner, source);
    announce(runner, source, index, picks, None);
    resolve_all(runner);
}

fn tapped(runner: &GameRunner, id: ObjectId) -> bool {
    runner.state().objects[&id].tapped
}

fn has(runner: &GameRunner, id: ObjectId, keyword: Keyword) -> bool {
    runner.state().objects[&id].has_keyword(&keyword)
}

fn set_tapped(runner: &mut GameRunner, id: ObjectId) {
    runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn add_trawler(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Dream Trawler", 3, 5)
        .from_oracle_text_with_keywords(&["Flying", "Lifelink"], DREAM_TRAWLER)
        .id()
}

#[test]
fn dream_trawler_taps_itself() {
    let (mut scenario, bystanders) = board();
    let trawler = add_trawler(&mut scenario);
    let fodder = discard_fodder(&mut scenario);
    let mut runner = scenario.build();

    activate(&mut runner, trawler, &[fodder]);

    assert!(has(&runner, trawler, Keyword::Hexproof));
    assert_eq!(zone(&runner, fodder), Zone::Graveyard);
    assert!(tapped(&runner, trawler), "\"Tap it.\" taps Dream Trawler");
    bystanders.assert_untouched(&runner);
}

#[test]
fn witch_king_taps_himself() {
    let (mut scenario, bystanders) = board();
    let king = scenario
        .add_creature(P0, "Witch-king of Angmar", 5, 3)
        .from_oracle_text_with_keywords(&["Flying"], WITCH_KING)
        .id();
    let fodder = discard_fodder(&mut scenario);
    let mut runner = scenario.build();

    activate(&mut runner, king, &[fodder]);

    assert!(has(&runner, king, Keyword::Indestructible));
    assert!(tapped(&runner, king), "\"Tap him.\" taps the Witch-king");
    bystanders.assert_untouched(&runner);
}

#[test]
fn icehide_troll_pumps_and_taps_itself() {
    let (mut scenario, bystanders) = board();
    scenario.with_mana_pool(
        P0,
        vec![mana(ManaType::Green, true), mana(ManaType::Green, true)],
    );
    let troll = scenario
        .add_creature_from_oracle(P0, "Icehide Troll", 2, 3, ICEHIDE_TROLL)
        .id();
    let mut runner = scenario.build();

    activate(&mut runner, troll, &[]);

    assert!(has(&runner, troll, Keyword::Indestructible));
    assert_eq!(
        runner.state().objects[&troll].power(Reader::Outside),
        Some(4)
    );
    assert!(tapped(&runner, troll));
    bystanders.assert_untouched(&runner);
}

#[test]
fn homarid_warrior_taps_itself_and_stays_tapped() {
    let (mut scenario, bystanders) = board();
    scenario.with_mana_pool(P0, vec![mana(ManaType::Blue, false)]);
    let warrior = scenario
        .add_creature_from_oracle(P0, "Homarid Warrior", 3, 3, HOMARID_WARRIOR)
        .id();
    let witness = scenario.add_creature(P0, "Tapped Witness", 1, 1).id();
    let mut runner = scenario.build();
    set_tapped(&mut runner, witness);

    activate(&mut runner, warrior, &[]);
    assert!(has(&runner, warrior, Keyword::Shroud));
    assert!(tapped(&runner, warrior));

    // Run through both opponents' turns to the controller's next main phase.
    for _ in 0..200 {
        let state = runner.state();
        if state.turn_number > 2 && state.active_player == P0 && state.phase == Phase::PreCombatMain
        {
            break;
        }
        let action = match &state.waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("unexpected prompt between turns: {other:?}"),
        };
        runner.act(action).expect("the no-choice answer is legal");
    }
    assert_eq!(runner.state().active_player, P0);
    assert_eq!(runner.state().phase, Phase::PreCombatMain);
    assert!(runner.state().turn_number > 2);
    assert!(matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0));
    assert!(!tapped(&runner, witness), "reach: the untap step happened");
    assert!(tapped(&runner, warrior), "it doesn't untap");
    bystanders.assert_untouched(&runner);
}

/// CR 701.26a: tapping a tapped permanent does nothing; the grant still applies.
#[test]
fn an_already_tapped_source_still_gains_the_keyword() {
    let (mut scenario, bystanders) = board();
    let trawler = add_trawler(&mut scenario);
    let fodder = discard_fodder(&mut scenario);
    let mut runner = scenario.build();
    set_tapped(&mut runner, trawler);

    activate(&mut runner, trawler, &[fodder]);

    assert!(has(&runner, trawler, Keyword::Hexproof));
    assert!(tapped(&runner, trawler));
    bystanders.assert_untouched(&runner);
}

/// Stands in for Bloodsworn Knight. Its printed P/T counts creature cards in the
/// graveyard; a fixed 4/4 is enough to observe the transform.
fn knight_back_face() -> BackFaceData {
    BackFaceData {
        is_swap_snapshot: false,
        trigger_printed_origins: Vec::new(),
        name: "Bloodsworn Knight".to_string(),
        power: Some(4),
        toughness: Some(4),
        loyalty: None,
        printed_loyalty: None,
        defense: None,
        card_types: CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec![],
        },
        mana_cost: ManaCost::default(),
        keywords: vec![],
        abilities: vec![],
        trigger_definitions: Default::default(),
        replacement_definitions: Default::default(),
        static_definitions: Default::default(),
        color: vec![],
        printed_ref: None,
        modal: None,
        additional_cost: None,
        strive_cost: None,
        casting_restrictions: vec![],
        casting_options: vec![],
        layout_kind: None,
        parse_warnings: vec![],
    }
}

/// Activate Bloodsworn Squire with `in_graveyard` creature cards there before
/// the discard adds one more.
fn squire_with_graveyard(in_graveyard: usize) -> (GameRunner, ObjectId, Bystanders) {
    let (mut scenario, bystanders) = board();
    scenario.with_mana_pool(
        P0,
        vec![
            mana(ManaType::Black, false),
            mana(ManaType::Colorless, false),
        ],
    );
    let squire = scenario
        .add_creature_from_oracle(P0, "Bloodsworn Squire", 3, 3, BLOODSWORN_SQUIRE)
        .id();
    for _ in 0..in_graveyard {
        scenario.add_creature_to_graveyard(P0, "Grizzly Bears", 2, 2);
    }
    let fodder = discard_fodder(&mut scenario);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&squire)
        .unwrap()
        .back_face = Some(knight_back_face());

    activate(&mut runner, squire, &[fodder]);
    assert_eq!(zone(&runner, fodder), Zone::Graveyard);
    (runner, squire, bystanders)
}

#[test]
fn bloodsworn_squire_taps_and_transforms() {
    let (runner, squire, bystanders) = squire_with_graveyard(3);
    assert!(runner.state().objects[&squire].transformed);
    assert!(tapped(&runner, squire));
    assert!(has(&runner, squire, Keyword::Indestructible));
    bystanders.assert_untouched(&runner);
}

#[test]
fn bloodsworn_squire_taps_without_transforming() {
    let (runner, squire, bystanders) = squire_with_graveyard(2);
    assert!(!runner.state().objects[&squire].transformed);
    assert!(tapped(&runner, squire));
    bystanders.assert_untouched(&runner);
}

#[test]
fn immersturm_predator_becomes_tapped_only_once() {
    let (mut scenario, bystanders) = board();
    let predator = scenario
        .add_creature(P0, "Immersturm Predator", 3, 3)
        .from_oracle_text_with_keywords(&["Flying"], IMMERSTURM_PREDATOR)
        .id();
    let first = scenario.add_creature(P0, "First Fodder", 1, 1).id();
    let second = scenario.add_creature(P0, "Second Fodder", 1, 1).id();
    let mut runner = scenario.build();
    let counters = |runner: &GameRunner| {
        runner.state().objects[&predator]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied()
    };

    activate(&mut runner, predator, &[first]);
    assert!(tapped(&runner, predator));
    assert_eq!(counters(&runner), Some(1), "\"becomes tapped\" triggered");

    activate(&mut runner, predator, &[second]);
    assert_eq!(zone(&runner, second), Zone::Graveyard);
    assert!(tapped(&runner, predator));
    assert_eq!(counters(&runner), Some(1), "it was already tapped");
    bystanders.assert_untouched(&runner);
}

/// CR 400.7: the returned creature is a new object, which "it" does not name.
#[test]
fn a_blinked_source_is_not_tapped() {
    let (mut scenario, bystanders) = board();
    let trawler = add_trawler(&mut scenario);
    let fodder = discard_fodder(&mut scenario);
    let cloudshift = scenario
        .add_spell_to_hand_from_oracle(P0, "Cloudshift", true, CLOUDSHIFT)
        .id();
    let mut runner = scenario.build();
    let index = costed_ability(&runner, trawler);
    announce(&mut runner, trawler, index, &[fodder], None);
    let incarnation = runner.state().objects[&trawler].incarnation;

    let _ = runner.cast(cloudshift).target_object(trawler).commit();
    runner.resolve_top();
    assert_ne!(runner.state().objects[&trawler].incarnation, incarnation);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the activation is still there"
    );
    resolve_all(&mut runner);

    assert_eq!(zone(&runner, trawler), Zone::Battlefield);
    assert!(!tapped(&runner, trawler));
    assert!(!has(&runner, trawler, Keyword::Hexproof));
    bystanders.assert_untouched(&runner);
}

/// CR 113.7a: the ability still names its source after control changes.
#[test]
fn a_stolen_source_is_still_tapped() {
    let (mut scenario, bystanders) = board();
    let trawler = add_trawler(&mut scenario);
    let fodder = discard_fodder(&mut scenario);
    let ray = scenario
        .add_spell_to_hand_from_oracle(P1, "Ray of Command", true, RAY_OF_COMMAND)
        .id();
    let mut runner = scenario.build();
    let index = costed_ability(&runner, trawler);
    announce(&mut runner, trawler, index, &[fodder], None);

    runner
        .act(GameAction::PassPriority)
        .expect("the controller passes");
    let _ = runner.cast(ray).target_object(trawler).commit();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&trawler].controller, P1);
    assert!(!tapped(&runner, trawler));
    resolve_all(&mut runner);

    assert_eq!(runner.state().objects[&trawler].controller, P1);
    assert!(has(&runner, trawler, Keyword::Hexproof));
    assert!(tapped(&runner, trawler));
    bystanders.assert_untouched(&runner);
}

#[test]
fn a_targeted_grant_taps_the_target() {
    let (mut scenario, bystanders) = board();
    scenario.with_mana_pool(P0, vec![mana(ManaType::Colorless, false)]);
    let gyome = scenario
        .add_creature(P0, "Gyome, Master Chef", 5, 3)
        .from_oracle_text_with_keywords(&["Trample"], GYOME)
        .id();
    let food = scenario
        .add_artifact_from_oracle(P0, "Food", "")
        .with_subtypes(vec!["Food"])
        .id();
    let victim = scenario.add_creature(P2, "Targeted Bear", 2, 2).id();
    let mut runner = scenario.build();

    let index = costed_ability(&runner, gyome);
    announce(&mut runner, gyome, index, &[food], Some(victim));
    resolve_all(&mut runner);

    assert!(has(&runner, victim, Keyword::Indestructible));
    assert!(tapped(&runner, victim));
    assert!(!tapped(&runner, gyome));
    bystanders.assert_untouched(&runner);
}

/// A declined "up to one target" leaves "it" with no referent, so the source is
/// not untapped.
#[test]
fn a_declined_optional_target_leaves_the_source_alone() {
    let (mut scenario, bystanders) = board();
    let tyvar = scenario
        .add_planeswalker_from_oracle(P0, "Tyvar Kell", "Tyvar", 3, TYVAR_KELL)
        .id();
    let elf = scenario
        .add_creature(P0, "Llanowar Elves", 1, 1)
        .with_subtypes(vec!["Elf"])
        .id();
    let mut runner = scenario.build();
    set_tapped(&mut runner, tyvar);
    let index = runner.state().objects[&tyvar]
        .abilities
        .iter()
        .position(|a| matches!(a.effect.as_ref(), Effect::PutCounter { .. }))
        .expect("Tyvar Kell's +1");

    announce(&mut runner, tyvar, index, &[], None);
    resolve_all(&mut runner);

    assert_eq!(
        runner.state().objects[&tyvar]
            .counters(Reader::Outside)
            .get(&CounterType::Loyalty),
        Some(&4),
        "reach: the +1 was paid"
    );
    assert!(tapped(&runner, tyvar));
    assert!(runner.state().objects[&elf]
        .counters(Reader::Outside)
        .is_empty());
    bystanders.assert_untouched(&runner);
}
