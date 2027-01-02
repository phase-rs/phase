//! Regression for GitHub issue #8132 — a from-among battlefield put followed by
//! an instruction about the put card. The unchosen looked-at cards all go to the
//! bottom of the library (CR 608.2c + CR 401.4), and "it" is the card just put
//! onto the battlefield (CR 400.7j).

use engine::game::combat::AttackTarget;
use engine::game::dungeon::{dungeon_sentinel_id, room_effects, DungeonId};
use engine::game::effects::resolve_ability_chain;
use engine::game::engine::apply_as_current;
use engine::game::game_object::AttachTarget;
use engine::game::keywords::has_keyword;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::card_type::CoreType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::ManaCost;
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const WINOTA_ORACLE: &str = "Whenever a non-Human creature you control attacks, look at the top six cards of your library. You may put a Human creature card from among them onto the battlefield tapped and attacking. It gains indestructible until end of turn. Put the rest of the cards on the bottom of your library in a random order.";

const SKYHUNTER_ORACLE: &str = "Flying\nWhenever this creature attacks, look at the top six cards of your library. You may put an Aura or Equipment card from among them onto the battlefield. If an Equipment is put onto the battlefield this way, you may attach it to a creature you control. Put the rest of those cards on the bottom of your library in a random order.";

const AETHERMAGES_TOUCH_ORACLE: &str = "Reveal the top four cards of your library. You may put a creature card from among them onto the battlefield. It gains \"At the beginning of your end step, return this creature to its owner's hand.\" Then put the rest of the cards revealed this way on the bottom of your library in any order.";

/// The two cards below the looked-at ones. "On the bottom" is then
/// distinguishable from "left on top".
struct Below {
    first: ObjectId,
    second: ObjectId,
}

fn add_cards_below(scenario: &mut GameScenario) -> Below {
    let second = scenario.add_card_to_library_top(P0, "Below Two");
    let first = scenario.add_card_to_library_top(P0, "Below One");
    Below { first, second }
}

fn add_fillers(scenario: &mut GameScenario, count: usize) -> Vec<ObjectId> {
    (0..count)
        .map(|i| scenario.add_card_to_library_top(P0, &format!("Filler {i}")))
        .collect()
}

/// The library is the two untouched cards in order, then exactly `bottomed` in
/// any order.
fn assert_bottomed(runner: &GameRunner, below: &Below, bottomed: &[ObjectId]) {
    let library: Vec<ObjectId> = runner.state().players[0].library.iter().copied().collect();
    assert_eq!(library.len(), bottomed.len() + 2, "{library:?}");
    assert_eq!(library[..2], [below.first, below.second], "{library:?}");
    let mut actual = library[2..].to_vec();
    let mut expected = bottomed.to_vec();
    actual.sort_by_key(|id| id.0);
    expected.sort_by_key(|id| id.0);
    assert_eq!(actual, expected);
}

fn advance_to_dig_choice(runner: &mut GameRunner) -> (Vec<ObjectId>, Vec<ObjectId>) {
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::DigChoice {
                cards,
                selectable_cards,
                ..
            } => {
                return (
                    cards.into_iter().collect(),
                    selectable_cards.into_iter().collect(),
                )
            }
            WaitingFor::OrderTriggers { triggers, .. } => runner
                .act(GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                })
                .expect("order the triggers"),
            WaitingFor::Priority { .. } => runner
                .act(GameAction::PassPriority)
                .expect("pass priority toward the DigChoice"),
            other => panic!("unexpected state before the DigChoice: {other:?}"),
        };
    }
    panic!("never reached DigChoice");
}

fn keep(runner: &mut GameRunner, cards: Vec<ObjectId>) {
    runner
        .act(GameAction::SelectCards { cards })
        .expect("answer the DigChoice");
}

/// Resolve the rest of the stack, accepting no prompt other than priority.
fn finish_without_choices(runner: &mut GameRunner) {
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority")
            }
            other => panic!("unexpected prompt after the DigChoice: {other:?}"),
        };
    }
    panic!("the stack never emptied");
}

fn nothing_is_indestructible(runner: &GameRunner) -> bool {
    runner
        .state()
        .objects
        .values()
        .all(|object| !has_keyword(object, &Keyword::Indestructible))
}

struct Winota {
    runner: GameRunner,
    human: ObjectId,
    attacker: ObjectId,
    fillers: Vec<ObjectId>,
    below: Below,
}

/// Attack with a Goblin and stop at Winota's DigChoice.
fn winota_at_dig_choice() -> Winota {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let below = add_cards_below(&mut scenario);
    let fillers = add_fillers(&mut scenario, 5);
    let human = scenario
        .add_creature_to_library_top(P0, "Winota Human", 2, 2)
        .with_subtypes(vec!["Human"])
        .id();
    scenario
        .add_creature_from_oracle(P0, "Winota, Joiner of Forces", 4, 4, WINOTA_ORACLE)
        .with_subtypes(vec!["Human", "Warrior"]);
    let attacker = scenario
        .add_creature(P0, "Non-Human Attacker", 2, 2)
        .with_subtypes(vec!["Goblin"])
        .id();

    let mut runner = scenario.build();
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declare the non-Human attacker");
    let (_, selectable) = advance_to_dig_choice(&mut runner);
    assert!(
        selectable.contains(&human),
        "the Human creature card must be selectable"
    );
    Winota {
        runner,
        human,
        attacker,
        fillers,
        below,
    }
}

#[test]
fn winota_kept_human_is_indestructible_and_the_rest_is_bottomed() {
    let Winota {
        mut runner,
        human,
        attacker,
        fillers,
        below,
    } = winota_at_dig_choice();

    keep(&mut runner, vec![human]);
    finish_without_choices(&mut runner);

    let human_object = &runner.state().objects[&human];
    assert_eq!(human_object.zone, Zone::Battlefield);
    assert!(human_object.tapped, "the Human enters tapped");
    assert!(
        has_keyword(human_object, &Keyword::Indestructible),
        "\"It\" is the Human just put onto the battlefield"
    );
    assert!(
        !has_keyword(&runner.state().objects[&attacker], &Keyword::Indestructible),
        "the triggering attacker gains nothing"
    );
    assert!(
        runner
            .state()
            .combat
            .as_ref()
            .expect("combat remains active")
            .attackers
            .iter()
            .any(|info| info.object_id == human),
        "the Human enters attacking"
    );
    assert_bottomed(&runner, &below, &fillers);
}

#[test]
fn winota_declined_keep_bottoms_all_six_and_grants_nothing() {
    let Winota {
        mut runner,
        human,
        fillers,
        below,
        ..
    } = winota_at_dig_choice();

    keep(&mut runner, vec![]);
    finish_without_choices(&mut runner);

    assert!(nothing_is_indestructible(&runner));
    let mut all_six = fillers;
    all_six.push(human);
    assert_bottomed(&runner, &below, &all_six);
}

struct Skyhunter {
    runner: GameRunner,
    equipment: ObjectId,
    bear: ObjectId,
    fillers: Vec<ObjectId>,
    below: Below,
}

fn skyhunter_at_dig_choice() -> Skyhunter {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let below = add_cards_below(&mut scenario);
    let fillers = add_fillers(&mut scenario, 5);
    let equipment = scenario.add_card_to_library_top(P0, "Bonesplitter");
    let skyhunter = scenario
        .add_creature_from_oracle(P0, "Armored Skyhunter", 3, 3, SKYHUNTER_ORACLE)
        .id();
    let bear = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();

    let mut runner = scenario.build();
    {
        let object = runner
            .state_mut()
            .objects
            .get_mut(&equipment)
            .expect("the library card exists");
        object.card_types.core_types = vec![CoreType::Artifact];
        object.card_types.subtypes = vec!["Equipment".to_string()];
        object.base_card_types = object.card_types.clone();
    }
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(skyhunter, AttackTarget::Player(P1))])
        .expect("attack with Armored Skyhunter");
    let (_, selectable) = advance_to_dig_choice(&mut runner);
    assert!(selectable.contains(&equipment));
    Skyhunter {
        runner,
        equipment,
        bear,
        fillers,
        below,
    }
}

#[test]
fn armored_skyhunter_attaches_the_equipment_and_bottoms_the_rest() {
    let Skyhunter {
        mut runner,
        equipment,
        bear,
        fillers,
        below,
    } = skyhunter_at_dig_choice();

    keep(&mut runner, vec![equipment]);
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => break,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority")
            }
            WaitingFor::OptionalEffectChoice { .. } => runner
                .act(GameAction::DecideOptionalEffect { accept: true })
                .expect("accept the attach"),
            WaitingFor::EffectZoneChoice { .. } => runner
                .act(GameAction::SelectCards { cards: vec![bear] })
                .expect("attach to the other creature"),
            other => panic!("unexpected prompt: {other:?}"),
        };
    }

    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(AttachTarget::Object(bear))
    );
    assert_bottomed(&runner, &below, &fillers);
}

#[test]
fn armored_skyhunter_declined_keep_offers_no_attach() {
    let Skyhunter {
        mut runner,
        equipment,
        bear,
        fillers,
        below,
    } = skyhunter_at_dig_choice();

    keep(&mut runner, vec![]);
    finish_without_choices(&mut runner);

    assert_eq!(runner.state().objects[&equipment].attached_to, None);
    assert!(runner.state().objects[&bear].attachments.is_empty());
    let mut all_six = fillers;
    all_six.push(equipment);
    assert_bottomed(&runner, &below, &all_six);
}

struct Touch {
    runner: GameRunner,
    creature: ObjectId,
    fillers: Vec<ObjectId>,
    below: Below,
    bystander: ObjectId,
}

/// Cast Aethermage's Touch and stop at its DigChoice.
fn aethermages_touch_at_dig_choice() -> Touch {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let below = add_cards_below(&mut scenario);
    let fillers = add_fillers(&mut scenario, 3);
    let creature = scenario
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .id();
    let bystander = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P0, "Aethermage's Touch", true, AETHERMAGES_TOUCH_ORACLE)
        .with_mana_cost(ManaCost::generic(0))
        .id();

    let mut runner = scenario.build();
    let _ = runner.cast(spell).commit();
    let (_, selectable) = advance_to_dig_choice(&mut runner);
    assert!(selectable.contains(&creature));
    Touch {
        runner,
        creature,
        fillers,
        below,
        bystander,
    }
}

/// Resolve the spell; "in any order" may ask the owner to order the pile.
fn finish_ordering_the_pile(runner: &mut GameRunner) {
    for _ in 0..20 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } if runner.state().stack.is_empty() => return,
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority")
            }
            WaitingFor::EffectZoneChoice { cards, .. } => runner
                .act(GameAction::SelectCards {
                    cards: cards.into_iter().collect(),
                })
                .expect("order the bottom pile"),
            WaitingFor::DigBottomOrder { cards, .. } => runner
                .act(GameAction::SelectCards { cards })
                .expect("order the bottom pile"),
            other => panic!("unexpected prompt: {other:?}"),
        };
    }
    panic!("the stack never emptied");
}

/// Pass through the turn until the end step has nothing left on the stack.
/// Attacks are declined.
fn pass_through_end_step(runner: &mut GameRunner) {
    for _ in 0..60 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. }
                if runner.state().phase == Phase::End && runner.state().stack.is_empty() =>
            {
                return
            }
            WaitingFor::Priority { .. } => {
                runner.act(GameAction::PassPriority).expect("pass priority")
            }
            WaitingFor::DeclareAttackers { .. } => runner
                .act(GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                })
                .expect("declare no attackers"),
            other => panic!("unexpected prompt before the end step: {other:?}"),
        };
    }
    panic!("never finished the end step");
}

#[test]
fn aethermages_touch_returns_the_put_creature_at_the_end_step() {
    let Touch {
        mut runner,
        creature,
        fillers,
        below,
        ..
    } = aethermages_touch_at_dig_choice();

    keep(&mut runner, vec![creature]);
    finish_ordering_the_pile(&mut runner);

    assert_eq!(runner.state().objects[&creature].zone, Zone::Battlefield);
    assert_bottomed(&runner, &below, &fillers);

    pass_through_end_step(&mut runner);
    assert_eq!(
        runner.state().objects[&creature].zone,
        Zone::Hand,
        "the granted trigger is on the creature that was put onto the battlefield"
    );
}

#[test]
fn aethermages_touch_declined_keep_bottoms_all_four() {
    let Touch {
        mut runner,
        creature,
        fillers,
        below,
        bystander,
    } = aethermages_touch_at_dig_choice();

    keep(&mut runner, vec![]);
    finish_ordering_the_pile(&mut runner);

    let mut all_four = fillers;
    all_four.push(creature);
    assert_bottomed(&runner, &below, &all_four);

    pass_through_end_step(&mut runner);
    assert_eq!(
        runner.state().objects[&bystander].zone,
        Zone::Battlefield,
        "no other creature receives the granted trigger"
    );
}

/// Undercity, Throne of the Dead Three with no creature card among the ten:
/// nothing is put onto the battlefield, so nothing gains hexproof.
#[test]
fn undercity_throne_room_with_nothing_to_keep_grants_no_hexproof() {
    let mut scenario = GameScenario::new();
    for i in 0..10 {
        scenario.add_card_to_library_top(P0, &format!("Noncreature {i}"));
    }
    scenario.add_creature(P0, "Runeclaw Bear", 2, 2);

    let mut runner = scenario.build();
    let (ability, _) = room_effects(DungeonId::Undercity, 8, dungeon_sentinel_id(P0), P0);
    let mut events = Vec::new();
    resolve_ability_chain(runner.state_mut(), &ability, &mut events, 0)
        .expect("Throne room begins resolving");

    if let WaitingFor::DigChoice { cards, .. } = runner.state().waiting_for.clone() {
        assert_eq!(cards.len(), 10);
        let result = apply_as_current(
            runner.state_mut(),
            GameAction::SelectCards { cards: vec![] },
        )
        .expect("keep nothing");
        events.extend(result.events);
    }

    assert!(
        events
            .iter()
            .any(|event| matches!(event, GameEvent::CardsRevealed { card_ids, .. } if card_ids.len() == 10)),
        "the ten cards were revealed"
    );
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::PlayerPerformedAction {
                action: PlayerActionKind::ShuffledLibrary,
                ..
            }
        )),
        "the library was shuffled"
    );
    assert!(runner
        .state()
        .objects
        .values()
        .all(|object| !has_keyword(object, &Keyword::Hexproof)));
}
