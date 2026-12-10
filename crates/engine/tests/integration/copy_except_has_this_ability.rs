//! CR 707.9a: a copy exception whose "has" grant list names "this ability" next
//! to other members — "except it has flying and this ability" — makes the
//! ability that contains the copy effect part of the copy's copiable values,
//! along with the granted keywords. Before the fix the has-list reader only read
//! keywords and silently dropped the "this ability" member, so the copy lost the
//! very ability that made it and could never copy again.
//!
//! The class (verbatim Oracle text):
//!
//! - Likeness Looter: "{X}: This creature becomes a copy of target creature card
//!   in your graveyard with mana value X, except it has flying and this ability.
//!   Activate only as a sorcery."
//! - Hulkling, Young Avenger: "Whenever you cast a noncreature spell, Hulkling
//!   becomes a copy of up to one other target creature until end of turn, except
//!   his name is Hulkling, Young Avenger, he's 4/4, and he has flying and this
//!   ability."
//! - Kimahri, Valiant Guardian: "Ronso Rage — At the beginning of combat on your
//!   turn, put a +1/+1 counter on Kimahri and tap target creature an opponent
//!   controls. Then you may have Kimahri become a copy of that creature, except
//!   its name is Kimahri, Valiant Guardian and it has vigilance and this
//!   ability."
//! - Lazav, Dimir Mastermind: "Whenever a creature card is put into an
//!   opponent's graveyard from anywhere, you may have Lazav become a copy of that
//!   card, except its name is Lazav, Dimir Mastermind, it's legendary in addition
//!   to its other types, and it has hexproof and this ability."
//! - Mimeoplasm, Revered One: "{2}: Mimeoplasm becomes a copy of target creature
//!   card exiled with it, except it's 0/0 and has this ability." (parser rows
//!   only: its "As Mimeoplasm enters …" line is unsupported).
//!
//! CR 707.2: the copy takes only the copiable values of the original plus the
//! listed exceptions — so Likeness Looter keeps its {X} ability but not its {T}
//! loot ability. CR 602.5d: the retained {X} ability keeps its "Activate only as
//! a sorcery" restriction. The class cards are built from their live Oracle text
//! (not the card-data fixture) so these tests read the parser under test; the
//! textless or one-line partner cards come from the card-data fixture.

use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::Supertype;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const LIKENESS_ORACLE: &str = "Flying\n{T}: Draw a card, then discard a card.\n{X}: This creature becomes a copy of target creature card in your graveyard with mana value X, except it has flying and this ability. Activate only as a sorcery.";

const HULKLING_ORACLE: &str = "Flying\nWhenever you cast a noncreature spell, Hulkling becomes a copy of up to one other target creature until end of turn, except his name is Hulkling, Young Avenger, he's 4/4, and he has flying and this ability.";

const KIMAHRI_ORACLE: &str = "Vigilance\nRonso Rage — At the beginning of combat on your turn, put a +1/+1 counter on Kimahri and tap target creature an opponent controls. Then you may have Kimahri become a copy of that creature, except its name is Kimahri, Valiant Guardian and it has vigilance and this ability.";

const LAZAV_ORACLE: &str = "Hexproof\nWhenever a creature card is put into an opponent's graveyard from anywhere, you may have Lazav become a copy of that card, except its name is Lazav, Dimir Mastermind, it's legendary in addition to its other types, and it has hexproof and this ability.";

/// Place a printed card from the card-data fixture.
fn printed(
    scenario: &mut GameScenario,
    player: engine::types::player::PlayerId,
    name: &str,
    zone: Zone,
) -> ObjectId {
    scenario.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("the copy-exception class tests need the card-data fixture"),
    )
}

fn pool(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    (0..count)
        .map(|_| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect()
}

/// How the driver answers the prompts of one action.
struct Answers {
    /// The announced X (CR 602.2b + CR 601.2b), when the action has one.
    x: Option<u32>,
    /// Target answers, in prompt order (spell targets and trigger targets alike).
    targets: Vec<ObjectId>,
    /// The answer to every `OptionalEffectChoice` ("you may", CR 603.5).
    accept_optional: bool,
}

/// What the driver saw while it ran.
#[derive(Default)]
struct Prompts {
    /// Legal targets of each triggered-ability target prompt, in order.
    trigger_targets: Vec<Vec<TargetRef>>,
    /// Number of `OptionalEffectChoice` prompts the engine issued.
    optional: usize,
}

/// Answer prompts until the stack is empty and a player has priority (the
/// completion state). Every prompt the engine issues is answered; any window the
/// driver does not expect panics, so a missing or extra decision is audible.
fn drive(runner: &mut GameRunner, mut answers: Answers) -> Prompts {
    let mut prompts = Prompts::default();
    for _ in 0..64 {
        let action = match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return prompts;
                }
                GameAction::PassPriority
            }
            WaitingFor::ChooseXValue { .. } => GameAction::ChooseX {
                value: answers.x.expect("an X prompt arrived without an X answer"),
            },
            WaitingFor::ManaPayment { .. } => GameAction::PassPriority,
            WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => choose_target(
                &mut answers.targets,
                &target_slots[selection.current_slot].legal_targets,
            ),
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let legal = target_slots[selection.current_slot].legal_targets.clone();
                let action = choose_target(&mut answers.targets, &legal);
                prompts.trigger_targets.push(legal);
                action
            }
            WaitingFor::OptionalEffectChoice { .. } => {
                prompts.optional += 1;
                GameAction::DecideOptionalEffect {
                    accept: answers.accept_optional,
                }
            }
            other => panic!("drive: unexpected window {other:?}"),
        };
        runner
            .act(action)
            .unwrap_or_else(|err| panic!("drive: action rejected: {err:?}"));
    }
    panic!("drive: the stack did not empty within the iteration budget");
}

fn choose_target(queue: &mut Vec<ObjectId>, legal: &[TargetRef]) -> GameAction {
    assert!(
        !queue.is_empty(),
        "a target prompt arrived with no queued answer; legal = {legal:?}"
    );
    let target = TargetRef::Object(queue.remove(0));
    assert!(
        legal.contains(&target),
        "queued target {target:?} is not legal here: {legal:?}"
    );
    GameAction::ChooseTarget {
        target: Some(target),
    }
}

fn cast(runner: &mut GameRunner, spell: ObjectId) {
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id: runner.state().objects[&spell].card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting the spell must be accepted");
}

fn copy_ability_index(runner: &GameRunner, id: ObjectId) -> Option<usize> {
    runner.state().objects[&id]
        .abilities
        .iter()
        .position(|a| matches!(*a.effect, Effect::BecomeCopy { .. }))
}

fn subtypes(runner: &GameRunner, id: ObjectId) -> Vec<String> {
    runner.state().objects[&id].card_types.subtypes.clone()
}

fn has_trigger(runner: &GameRunner, id: ObjectId, mode: TriggerMode) -> bool {
    runner.state().objects[&id]
        .trigger_definitions
        .iter_all()
        .any(|entry| entry.definition.mode == mode)
}

/// Activate the copy ability of `looter` with the announced X and target.
fn activate_copy(runner: &mut GameRunner, looter: ObjectId, x: u32, target: ObjectId) {
    let ability_index = copy_ability_index(runner, looter).expect(
        "CR 707.9a: the creature must still have its copy ability (\"this ability\") to activate",
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: looter,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activating the copy ability must be accepted");
    // The target prompt appears only when the target is not the sole legal one.
    drive(
        runner,
        Answers {
            x: Some(x),
            targets: vec![target],
            accept_optional: true,
        },
    );
}

/// CR 707.9a + CR 707.2 + CR 602.5d: Likeness Looter becomes a copy of a
/// graveyard creature card, keeps flying and its {X} ability, loses the {T} loot
/// ability, and activates the retained {X} ability again to copy another card.
///
/// REVERT DISCRIMINATOR: at base the copy has no `BecomeCopy` ability, so the
/// "abilities contain a BecomeCopy" assertion after activation 1 fails (and the
/// second activation has no ability to find).
#[test]
fn likeness_looter_keeps_its_copy_ability_and_copies_again() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // Funds X = 2 and then X = 3 from the pool.
    scenario.with_mana_pool(P0, pool(ManaType::Colorless, 5));
    let looter = scenario
        .add_creature(P0, "Likeness Looter", 1, 1)
        .with_subtypes(vec!["Faerie", "Shapeshifter"])
        .from_oracle_text_with_keywords(&["flying"], LIKENESS_ORACLE)
        .id();
    // Mana value 2 and mana value 3 creature cards in the graveyard.
    let bears = printed(&mut scenario, P0, "Grizzly Bears", Zone::Graveyard);
    let courser = printed(&mut scenario, P0, "Centaur Courser", Zone::Graveyard);
    let mut runner = scenario.build();

    // Reach-guard: the printed card has both activated abilities.
    assert!(
        runner.state().objects[&looter]
            .abilities
            .iter()
            .any(|a| matches!(*a.effect, Effect::Draw { .. })),
        "the printed Likeness Looter must have its {{T}} loot ability"
    );

    activate_copy(&mut runner, looter, 2, bears);
    {
        let obj = &runner.state().objects[&looter];
        assert_eq!(obj.name, "Grizzly Bears", "X = 2 copies Grizzly Bears");
        assert_eq!((obj.power, obj.toughness), (Some(2), Some(2)));
        assert_eq!(subtypes(&runner, looter), ["Bear"]);
        assert!(
            obj.has_keyword(&Keyword::Flying),
            "CR 707.9a: the copy has flying"
        );
        assert!(
            copy_ability_index(&runner, looter).is_some(),
            "CR 707.9a: the copy keeps \"this ability\" (the {{X}} copy ability), got {:?}",
            obj.abilities
        );
        assert!(
            !obj.abilities
                .iter()
                .any(|a| matches!(*a.effect, Effect::Draw { .. })),
            "CR 707.2: the {{T}} loot ability is not part of the copy, got {:?}",
            obj.abilities
        );
    }

    // The retained ability is activated again from the copy (a fresh copy
    // effect), with its sorcery-speed restriction satisfied in the main phase.
    activate_copy(&mut runner, looter, 3, courser);
    let obj = &runner.state().objects[&looter];
    assert_eq!(obj.name, "Centaur Courser", "X = 3 copies Centaur Courser");
    assert_eq!((obj.power, obj.toughness), (Some(3), Some(3)));
    assert_eq!(subtypes(&runner, looter), ["Centaur", "Warrior"]);
    assert!(obj.has_keyword(&Keyword::Flying));
    assert!(
        copy_ability_index(&runner, looter).is_some(),
        "the second copy keeps the {{X}} ability too, got {:?}",
        obj.abilities
    );
}

/// CR 707.9a + CR 707.9b: Hulkling becomes a copy of another creature until end
/// of turn, keeps its name, 4/4, flying, and its cast trigger — so the next
/// noncreature spell triggers it again from the copy.
///
/// REVERT DISCRIMINATOR: at base the copy has no cast trigger, so the second
/// Giant Growth produces no Hulkling trigger prompt.
#[test]
fn hulkling_retained_trigger_fires_again_from_the_copy() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(ManaType::Green, 2));
    let hulkling = scenario
        .add_creature(P0, "Hulkling, Young Avenger", 4, 4)
        .as_legendary()
        .with_subtypes(vec!["Kree", "Skrull", "Hero"])
        .from_oracle_text_with_keywords(&["flying"], HULKLING_ORACLE)
        .id();
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let courser = printed(&mut scenario, P1, "Centaur Courser", Zone::Battlefield);
    let growth_1 = printed(&mut scenario, P0, "Giant Growth", Zone::Hand);
    let growth_2 = printed(&mut scenario, P0, "Giant Growth", Zone::Hand);
    let mut runner = scenario.build();

    // Both Giant Growths target Grizzly Bears, never Hulkling, so Hulkling's own
    // P/T stays the copy exception's 4/4.
    cast(&mut runner, growth_1);
    let first = drive(
        &mut runner,
        Answers {
            x: None,
            targets: vec![bears, bears],
            accept_optional: true,
        },
    );
    assert_eq!(
        first.trigger_targets.len(),
        1,
        "the printed Hulkling triggers on the first noncreature spell"
    );
    let legal = &first.trigger_targets[0];
    assert!(
        legal.contains(&TargetRef::Object(bears)) && legal.contains(&TargetRef::Object(courser)),
        "the other creatures are legal targets, got {legal:?}"
    );
    assert!(
        !legal.contains(&TargetRef::Object(hulkling)),
        "\"other target creature\" excludes Hulkling itself, got {legal:?}"
    );
    {
        let obj = &runner.state().objects[&hulkling];
        assert_eq!(obj.name, "Hulkling, Young Avenger");
        assert_eq!(
            (obj.power, obj.toughness),
            (Some(4), Some(4)),
            "CR 707.9b: the copy is 4/4, not Grizzly Bears' 2/2"
        );
        assert!(obj.has_keyword(&Keyword::Flying));
        assert_eq!(subtypes(&runner, hulkling), ["Bear"]);
        assert!(
            has_trigger(&runner, hulkling, TriggerMode::SpellCast),
            "CR 707.9a: the copy keeps \"this ability\" (the cast trigger)"
        );
    }

    cast(&mut runner, growth_2);
    let second = drive(
        &mut runner,
        Answers {
            x: None,
            targets: vec![bears, courser],
            accept_optional: true,
        },
    );
    assert_eq!(
        second.trigger_targets.len(),
        1,
        "CR 707.9a: the retained cast trigger fires again from the copy"
    );
    let obj = &runner.state().objects[&hulkling];
    assert_eq!(obj.name, "Hulkling, Young Avenger");
    assert_eq!((obj.power, obj.toughness), (Some(4), Some(4)));
    assert!(obj.has_keyword(&Keyword::Flying));
    assert_eq!(subtypes(&runner, hulkling), ["Centaur", "Warrior"]);
}

/// Kimahri on P0's battlefield; Hill Giant and Grizzly Bears on P1's (two legal
/// targets, so the trigger's target prompt is interactive).
fn kimahri_board() -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let kimahri = scenario
        .add_creature(P0, "Kimahri, Valiant Guardian", 3, 3)
        .as_legendary()
        .with_subtypes(vec!["Cat", "Warrior"])
        .from_oracle_text_with_keywords(&["ronso rage", "vigilance"], KIMAHRI_ORACLE)
        .id();
    let giant = printed(&mut scenario, P1, "Hill Giant", Zone::Battlefield);
    printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let mut runner = scenario.build();
    runner.advance_to_phase(Phase::BeginCombat);
    (runner, kimahri, giant)
}

/// CR 707.9a + CR 707.9b + CR 707.2 + CR 122.1a: Kimahri taps Hill Giant, gets a +1/+1
/// counter, and becomes a copy of Hill Giant named Kimahri with vigilance and
/// the Ronso Rage trigger. The counter is not a copiable value and stays.
///
/// REVERT DISCRIMINATOR: at base the copy has no beginning-of-combat trigger.
#[test]
fn kimahri_copy_keeps_vigilance_and_ronso_rage() {
    let (mut runner, kimahri, giant) = kimahri_board();
    let prompts = drive(
        &mut runner,
        Answers {
            x: None,
            targets: vec![giant],
            accept_optional: true,
        },
    );
    assert_eq!(prompts.trigger_targets.len(), 1, "Ronso Rage triggers once");
    assert_eq!(prompts.optional, 1, "one \"you may\" copy decision");
    assert!(
        runner.state().objects[&giant].tapped,
        "Hill Giant is tapped"
    );
    let obj = &runner.state().objects[&kimahri];
    assert_eq!(obj.name, "Kimahri, Valiant Guardian");
    assert_eq!(subtypes(&runner, kimahri), ["Giant"]);
    assert!(obj.has_keyword(&Keyword::Vigilance));
    assert_eq!(obj.counters.get(&CounterType::Plus1Plus1), Some(&1));
    assert_eq!(
        (obj.power, obj.toughness),
        (Some(4), Some(4)),
        "Hill Giant's 3/3 plus the +1/+1 counter"
    );
    assert!(
        has_trigger(&runner, kimahri, TriggerMode::Phase),
        "CR 707.9a: the copy keeps \"this ability\" (Ronso Rage)"
    );
}

/// Decline sibling: declining the optional copy leaves Kimahri un-copied, with
/// the counter and the tapped Hill Giant from the earlier instructions.
#[test]
fn kimahri_declined_copy_leaves_it_uncopied() {
    let (mut runner, kimahri, giant) = kimahri_board();
    let prompts = drive(
        &mut runner,
        Answers {
            x: None,
            targets: vec![giant],
            accept_optional: false,
        },
    );
    assert_eq!(prompts.trigger_targets.len(), 1, "Ronso Rage triggers once");
    assert_eq!(prompts.optional, 1, "one \"you may\" copy decision");
    assert!(runner.state().objects[&giant].tapped);
    let obj = &runner.state().objects[&kimahri];
    assert_eq!(subtypes(&runner, kimahri), ["Cat", "Warrior"]);
    assert_eq!(obj.counters.get(&CounterType::Plus1Plus1), Some(&1));
    assert_eq!((obj.power, obj.toughness), (Some(4), Some(4)));
}

/// Lazav on P0's battlefield, two Murders in P0's hand, Grizzly Bears and
/// Centaur Courser on P1's battlefield.
fn lazav_board() -> (GameRunner, ObjectId, [ObjectId; 2], [ObjectId; 2]) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(P0, pool(ManaType::Black, 6));
    let lazav = scenario
        .add_creature(P0, "Lazav, Dimir Mastermind", 3, 3)
        .as_legendary()
        .with_subtypes(vec!["Shapeshifter"])
        .from_oracle_text_with_keywords(&["hexproof"], LAZAV_ORACLE)
        .id();
    let bears = printed(&mut scenario, P1, "Grizzly Bears", Zone::Battlefield);
    let courser = printed(&mut scenario, P1, "Centaur Courser", Zone::Battlefield);
    let murder_1 = printed(&mut scenario, P0, "Murder", Zone::Hand);
    let murder_2 = printed(&mut scenario, P0, "Murder", Zone::Hand);
    (
        scenario.build(),
        lazav,
        [bears, courser],
        [murder_1, murder_2],
    )
}

/// CR 707.9a + CR 707.9b + CR 603.5 + CR 608.2d: each creature card put into
/// an opponent's graveyard triggers Lazav; accepting makes Lazav a copy of that
/// card named Lazav, legendary, with hexproof and the trigger itself — so the
/// next creature card triggers it again from the copy. The driver answers every
/// optional prompt the engine issues and counts them: the trigger has one "you
/// may", so each resolution asks exactly once.
///
/// REVERT DISCRIMINATOR: at base the copy has no trigger, so the second Murder
/// produces no optional prompt (count 0, not 1).
#[test]
fn lazav_dimir_mastermind_retained_trigger_fires_again_from_the_copy() {
    let (mut runner, lazav, [bears, courser], [murder_1, murder_2]) = lazav_board();

    cast(&mut runner, murder_1);
    let first = drive(
        &mut runner,
        Answers {
            x: None,
            targets: vec![bears],
            accept_optional: true,
        },
    );
    assert_eq!(first.optional, 1, "one \"you may\" decision per resolution");
    {
        let obj = &runner.state().objects[&lazav];
        assert_eq!(obj.name, "Lazav, Dimir Mastermind");
        assert!(obj.card_types.supertypes.contains(&Supertype::Legendary));
        assert!(obj.has_keyword(&Keyword::Hexproof));
        assert_eq!(subtypes(&runner, lazav), ["Bear"]);
        assert_eq!((obj.power, obj.toughness), (Some(2), Some(2)));
        assert!(
            has_trigger(&runner, lazav, TriggerMode::ChangesZone),
            "CR 707.9a: the copy keeps \"this ability\" (the graveyard trigger)"
        );
    }

    cast(&mut runner, murder_2);
    let second = drive(
        &mut runner,
        Answers {
            x: None,
            targets: vec![courser],
            accept_optional: true,
        },
    );
    assert_eq!(
        second.optional, 1,
        "CR 707.9a: the retained trigger fires again from the copy and asks once"
    );
    let obj = &runner.state().objects[&lazav];
    assert_eq!(obj.name, "Lazav, Dimir Mastermind");
    assert!(obj.card_types.supertypes.contains(&Supertype::Legendary));
    assert!(obj.has_keyword(&Keyword::Hexproof));
    assert_eq!(subtypes(&runner, lazav), ["Centaur", "Warrior"]);
    assert_eq!((obj.power, obj.toughness), (Some(3), Some(3)));
}

/// Decline sibling: declining the first trigger leaves Lazav un-copied; the
/// trigger still asks exactly once.
#[test]
fn lazav_dimir_mastermind_declined_copy_leaves_it_uncopied() {
    let (mut runner, lazav, [bears, _], [murder_1, _]) = lazav_board();

    cast(&mut runner, murder_1);
    let prompts = drive(
        &mut runner,
        Answers {
            x: None,
            targets: vec![bears],
            accept_optional: false,
        },
    );
    assert_eq!(
        prompts.optional, 1,
        "one \"you may\" decision per resolution"
    );
    let obj = &runner.state().objects[&lazav];
    assert_eq!(obj.name, "Lazav, Dimir Mastermind");
    assert_eq!(subtypes(&runner, lazav), ["Shapeshifter"]);
    assert_eq!((obj.power, obj.toughness), (Some(3), Some(3)));
}
