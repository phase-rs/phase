//! Runtime coverage for a self-reference possessive (`~'s`) inside an effect
//! sentence: the clause splitter reads its apostrophe as a possessive
//! (CR 201.5 + CR 201.5c), so the clause boundaries after it are kept and
//! every later instruction resolves in the order written (CR 608.2c).
//!
//! Cards (verbatim Oracle text, MTGJSON AtomicCards 5.3.0+20261021):
//!
//! * Rampant Rejuvenator — "This creature enters with two +1/+1 counters on
//!   it.\nWhen this creature dies, search your library for up to X basic land
//!   cards, where X is this creature's power, put them onto the battlefield,
//!   then shuffle." Ruling: "Use Rampant Rejuvenator's power as it last
//!   existed on the battlefield to determine the value of X for its last
//!   ability."
//! * Sisay, Weatherlight Captain — "Sisay gets +1/+1 for each color among
//!   other legendary permanents you control.\n{W}{U}{B}{R}{G}: Search your
//!   library for a legendary permanent card with mana value less than Sisay's
//!   power, put that card onto the battlefield, then shuffle."
//! * Yasova Dragonclaw — "Trample\nAt the beginning of combat on your turn,
//!   you may pay {1}{U/R}{U/R}. If you do, gain control of target creature an
//!   opponent controls with power less than Yasova Dragonclaw's power until
//!   end of turn, untap that creature, and it gains haste until end of turn."
//!   Ruling: "The powers of the target creature and Yasova Dragonclaw are
//!   checked as you put the ability on the stack and again as the ability
//!   resolves."
//! * Tamiyo, Compleated Sage — "[−7]: Create Tamiyo's Notebook, a legendary
//!   colorless Book artifact token with "Spells you cast cost {2} less to
//!   cast" and "{T}: Draw a card."" (full text in `TAMIYO`).
//! * Key to the Archive — "This artifact enters tapped.\nWhen this artifact
//!   enters, draft a card from this artifact's spellbook, then discard a
//!   card.\n{T}: Add two mana in any combination of colors." Drafting is
//!   digital-only Alchemy; the Comprehensive Rules have no entry for it.
//! * Supporting cards: Bayou ("({T}: Add {B} or {G}.)", Land — Swamp Forest),
//!   Murder ("Destroy target creature."), Giant Growth ("Target creature gets
//!   +3/+3 until end of turn."), Isamaru, Hound of Konda, Thalia, Guardian of
//!   Thraben, Ornithopter, Hill Giant, Savannah Lions, Rumbling Baloth,
//!   Grizzly Bears and basic lands.
//!
//! Rampant Rejuvenator, Sisay, Yasova Dragonclaw, Key to the Archive, Bayou
//! and three of Key to the Archive's spellbook entries are built at test time
//! from their pinned MTGJSON records (`PINNED_ATOMIC`) and parsed by the
//! current parser, so the tests read the parser under test rather than the
//! committed fixture's exported copies of the same cards.

use engine::game::object_reads::Reader;
use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;

use engine::database::mtgjson::AtomicCard;
use engine::database::synthesis::build_oracle_face;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{Effect, EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::{CoreType, Supertype};
use engine::types::counter::CounterType;
use engine::types::events::{GameEvent, PlayerActionKind};
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaCost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

type CardDatabase = engine::database::CardDatabase;

const TAMIYO: &str = "Compleated ({G/U/P} can be paid with {G}, {U}, or 2 life. If life was paid, this planeswalker enters with two fewer loyalty counters.)\n[+1]: Tap up to one target artifact or creature. It doesn't untap during its controller's next untap step.\n[−X]: Exile target nonland permanent card with mana value X from your graveyard. Create a token that's a copy of that card.\n[−7]: Create Tamiyo's Notebook, a legendary colorless Book artifact token with \"Spells you cast cost {2} less to cast\" and \"{T}: Draw a card.\"";

/// Key to the Archive's spellbook (MTGJSON `relatedCards.spellbook`).
const KEY_TO_THE_ARCHIVE_SPELLBOOK: [&str; 15] = [
    "Approach of the Second Sun",
    "Claim the Firstborn",
    "Counterspell",
    "Day of Judgment",
    "Demonic Tutor",
    "Despark",
    "Doom Blade",
    "Electrolyze",
    "Growth Spiral",
    "Krosan Grip",
    "Lightning Bolt",
    "Lightning Helix",
    "Putrefy",
    "Regrowth",
    "Time Warp",
];

/// Upper bound on single actions a drive may take.
const DRIVE_CAP: usize = 200;

/// The committed fixture's faces plus the pinned MTGJSON records, parsed now.
fn database() -> &'static CardDatabase {
    static DATABASE: OnceLock<CardDatabase> = OnceLock::new();
    DATABASE.get_or_init(|| {
        let fixture_names: BTreeSet<String> = [
            "Forest",
            "Island",
            "Mountain",
            "Swamp",
            "Murder",
            "Giant Growth",
            "Isamaru, Hound of Konda",
            "Thalia, Guardian of Thraben",
            "Ornithopter",
            "Hill Giant",
            "Savannah Lions",
            "Rumbling Baloth",
            "Grizzly Bears",
        ]
        .into_iter()
        .chain(KEY_TO_THE_ARCHIVE_SPELLBOOK)
        .map(str::to_owned)
        .collect();
        let json = shared_card_db()
            .expect("the committed card fixture")
            .export_subset_json(&fixture_names);
        let mut records: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&json).expect("the fixture exports named faces");
        let atomic_cards: Vec<AtomicCard> =
            serde_json::from_str(PINNED_ATOMIC).expect("pinned MTGJSON records");
        for card in &atomic_cards {
            let mut face = build_oracle_face(card, card.identifiers.scryfall_oracle_id.clone());
            face.metadata.spellbook = card.related_cards.spellbook.clone();
            records.insert(
                card.name.to_lowercase(),
                serde_json::to_value(face).unwrap(),
            );
        }
        for name in &fixture_names {
            assert!(
                records.contains_key(&name.to_lowercase()),
                "the fixture must carry {name}"
            );
        }
        CardDatabase::from_json_str(&serde_json::Value::Object(records).to_string()).unwrap()
    })
}

fn act(runner: &mut GameRunner, action: GameAction) -> Vec<GameEvent> {
    runner
        .act(action)
        .expect("the action must be accepted")
        .events
}

fn settled(runner: &GameRunner) -> bool {
    runner.state().stack.is_empty()
        && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
}

fn assert_settled(runner: &GameRunner) {
    assert!(
        settled(runner),
        "expected an empty stack and priority, got {:?} with {} stack entries",
        runner.state().waiting_for,
        runner.state().stack.len()
    );
}

/// Every library search and shuffle in `events`, in order.
fn library_actions(events: &[GameEvent]) -> Vec<(PlayerId, PlayerActionKind)> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::PlayerPerformedAction {
                player_id,
                action:
                    action @ (PlayerActionKind::SearchedLibrary | PlayerActionKind::ShuffledLibrary),
                ..
            } => Some((*player_id, *action)),
            _ => None,
        })
        .collect()
}

/// CR 701.23a + CR 701.24a + CR 608.2c: the controller searched, then
/// shuffled, and the shuffle was the source's own instruction.
fn assert_search_then_shuffle(events: &[GameEvent], source: ObjectId) {
    assert_eq!(
        library_actions(events),
        [
            (P0, PlayerActionKind::SearchedLibrary),
            (P0, PlayerActionKind::ShuffledLibrary),
        ],
        "the controller searches, then shuffles"
    );
    assert!(
        events.iter().any(|event| matches!(event,
            GameEvent::EffectResolved { kind: EffectKind::Shuffle, source_id, .. } if *source_id == source
        )),
        "the shuffle resolves as the source's instruction"
    );
}

fn library_to_battlefield(events: &[GameEvent]) -> Vec<ObjectId> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Library),
                to: Zone::Battlefield,
                ..
            } => Some(*object_id),
            _ => None,
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Rampant Rejuvenator
// ---------------------------------------------------------------------------

struct RejuvenatorDeath {
    runner: GameRunner,
    rejuvenator: ObjectId,
    basics: Vec<ObjectId>,
    events: Vec<GameEvent>,
}

/// Casts Rampant Rejuvenator, optionally pumps it with Giant Growth, then
/// destroys it with Murder and stops at the dies trigger's search.
fn rejuvenator_dies(pump: bool, basic_count: usize) -> RejuvenatorDeath {
    let db = database();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let rejuvenator = scenario.add_real_card(P0, "Rampant Rejuvenator", Zone::Hand, db);
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let growth = pump.then(|| scenario.add_real_card(P0, "Giant Growth", Zone::Hand, db));
    for _ in 0..3 {
        scenario.add_real_card(P0, "Swamp", Zone::Battlefield, db);
    }
    if pump {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let basics: Vec<ObjectId> = (0..basic_count)
        .map(|_| scenario.add_real_card(P0, "Forest", Zone::Library, db))
        .collect();
    // A printed nonbasic land with the Forest subtype: not a basic land card.
    let bayou = scenario.add_real_card(P0, "Bayou", Zone::Library, db);
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&rejuvenator)
        .unwrap()
        .mana_cost = ManaCost::zero();

    runner.cast(rejuvenator).resolve();
    // CR 614.1c: it enters with two +1/+1 counters.
    let creature = &runner.state().objects[&rejuvenator];
    assert_eq!(creature.zone, Zone::Battlefield);
    assert_eq!(
        creature
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1),
        Some(&2)
    );
    assert_eq!(creature.power(Reader::Outside), Some(2));
    assert_settled(&runner);

    if let Some(growth) = growth {
        runner.cast(growth).target_object(rejuvenator).resolve();
        assert_eq!(
            runner.state().objects[&rejuvenator].power(Reader::Outside),
            Some(5)
        );
        assert_settled(&runner);
    }

    let outcome = runner.cast(murder).target_object(rejuvenator).resolve();
    let events = outcome.events().to_vec();
    // CR 700.4: it died.
    assert_eq!(runner.state().objects[&rejuvenator].zone, Zone::Graveyard);
    let WaitingFor::SearchChoice {
        player,
        cards,
        count,
        up_to,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "the dies trigger must search: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    // CR 608.2h + CR 603.10a: X is the power it last had on the battlefield.
    assert_eq!(*count, if pump { 5 } else { 2 });
    assert!(*up_to, "the search is for up to X cards");
    let offered: HashSet<ObjectId> = cards.iter().copied().collect();
    assert_eq!(offered, basics.iter().copied().collect::<HashSet<_>>());
    assert!(!offered.contains(&bayou), "Bayou is not a basic land card");
    RejuvenatorDeath {
        runner,
        rejuvenator,
        basics,
        events,
    }
}

/// R1: the dies trigger puts X = 2 basics onto the battlefield, then its
/// controller shuffles.
#[test]
fn rampant_rejuvenator_dies_puts_x_basics_onto_the_battlefield_then_shuffles() {
    let RejuvenatorDeath {
        mut runner,
        rejuvenator,
        basics,
        mut events,
    } = rejuvenator_dies(false, 3);
    let picked = vec![basics[0], basics[1]];
    events.extend(act(
        &mut runner,
        GameAction::SelectCards {
            cards: picked.clone(),
        },
    ));
    for land in &picked {
        let object = &runner.state().objects[land];
        assert_eq!(object.zone, Zone::Battlefield);
        assert_eq!(object.controller, P0);
        assert!(!object.tapped, "the lands enter untapped");
    }
    assert_eq!(runner.state().objects[&basics[2]].zone, Zone::Library);
    assert_search_then_shuffle(&events, rejuvenator);
    assert_settled(&runner);
}

/// R2: X counts a continuous pump the creature had when it left the
/// battlefield (CR 608.2h + CR 613.4c).
#[test]
fn rampant_rejuvenator_x_uses_last_known_power_including_a_pump() {
    let RejuvenatorDeath {
        mut runner,
        rejuvenator,
        basics,
        mut events,
    } = rejuvenator_dies(true, 6);
    let picked = basics[..5].to_vec();
    events.extend(act(
        &mut runner,
        GameAction::SelectCards {
            cards: picked.clone(),
        },
    ));
    for land in &picked {
        assert_eq!(runner.state().objects[land].zone, Zone::Battlefield);
    }
    assert_eq!(runner.state().objects[&basics[5]].zone, Zone::Library);
    assert_search_then_shuffle(&events, rejuvenator);
    assert_settled(&runner);
}

/// R3: finding nothing still shuffles (CR 701.23b + CR 608.2c).
#[test]
fn rampant_rejuvenator_empty_find_still_shuffles() {
    let RejuvenatorDeath {
        mut runner,
        rejuvenator,
        basics,
        mut events,
    } = rejuvenator_dies(false, 3);
    let after_choice = act(&mut runner, GameAction::SelectCards { cards: vec![] });
    assert!(library_to_battlefield(&after_choice).is_empty());
    events.extend(after_choice);
    for land in &basics {
        assert_eq!(runner.state().objects[land].zone, Zone::Library);
    }
    assert_search_then_shuffle(&events, rejuvenator);
    assert_settled(&runner);
}

// ---------------------------------------------------------------------------
// Sisay, Weatherlight Captain
// ---------------------------------------------------------------------------

/// R4: the activated search has no where-X and still shuffles; the filter
/// reads Sisay's power.
#[test]
fn sisay_search_puts_the_legendary_card_onto_the_battlefield_then_shuffles() {
    let db = database();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sisay = scenario.add_real_card(P0, "Sisay, Weatherlight Captain", Zone::Battlefield, db);
    let isamaru = scenario.add_real_card(P0, "Isamaru, Hound of Konda", Zone::Library, db);
    let thalia = scenario.add_real_card(P0, "Thalia, Guardian of Thraben", Zone::Library, db);
    let ornithopter = scenario.add_real_card(P0, "Ornithopter", Zone::Library, db);
    scenario.with_mana_pool(
        P0,
        [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ]
        .into_iter()
        .map(|mana| ManaUnit::new(mana, ObjectId(0), false, vec![]))
        .collect(),
    );
    let mut runner = scenario.build();
    assert_eq!(
        runner.state().objects[&sisay].power(Reader::Outside),
        Some(2)
    );

    let outcome = runner.activate(sisay, 0).resolve();
    let mut events = outcome.events().to_vec();
    let WaitingFor::SearchChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "Sisay's ability must search: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    // Mana value 1 is less than power 2; Thalia's 2 is not, and Ornithopter
    // is not legendary.
    assert_eq!(cards.as_slice(), [isamaru]);
    events.extend(act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![isamaru],
        },
    ));
    assert_eq!(runner.state().objects[&isamaru].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&isamaru].controller, P0);
    assert_eq!(runner.state().objects[&thalia].zone, Zone::Library);
    assert_eq!(runner.state().objects[&ornithopter].zone, Zone::Library);
    assert_search_then_shuffle(&events, sisay);
    assert_settled(&runner);
}

// ---------------------------------------------------------------------------
// Yasova Dragonclaw
// ---------------------------------------------------------------------------

struct YasovaBoard {
    runner: GameRunner,
    yasova: ObjectId,
    hill_giant: ObjectId,
    lions: ObjectId,
    p1_growth: ObjectId,
    /// P0's Island, Island and Mountain: exactly the {1}{U/R}{U/R} payment.
    p0_lands: Vec<ObjectId>,
}

/// P0's precombat main with Yasova and three Islands/Mountains; P1 controls a
/// tapped Hill Giant, Savannah Lions, Rumbling Baloth and an untapped Forest
/// with Giant Growth in hand. Advances into beginning of combat, where the
/// trigger asks for its target.
fn yasova_at_target_prompt() -> YasovaBoard {
    let db = database();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let yasova = scenario.add_real_card(P0, "Yasova Dragonclaw", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let p0_lands: Vec<ObjectId> = ["Island", "Island", "Mountain"]
        .into_iter()
        .map(|land| scenario.add_real_card(P0, land, Zone::Battlefield, db))
        .collect();
    let hill_giant = scenario.add_real_card(P1, "Hill Giant", Zone::Battlefield, db);
    let lions = scenario.add_real_card(P1, "Savannah Lions", Zone::Battlefield, db);
    let baloth = scenario.add_real_card(P1, "Rumbling Baloth", Zone::Battlefield, db);
    scenario.add_real_card(P1, "Forest", Zone::Battlefield, db);
    let p1_growth = scenario.add_real_card(P1, "Giant Growth", Zone::Hand, db);
    for player in [P0, P1] {
        for _ in 0..4 {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&hill_giant)
        .unwrap()
        .tapped = true;

    runner.advance_to_phase(Phase::BeginCombat);
    // Two legal targets are staged because a trigger with exactly one legal
    // target is auto-targeted without a prompt.
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "Yasova's trigger must ask for its target: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    let [slot] = target_slots.as_slice() else {
        panic!("Yasova's trigger announces one target: {target_slots:?}");
    };
    let legal: HashSet<TargetRef> = slot.legal_targets.iter().cloned().collect();
    // Rumbling Baloth's power is not less than 4; Grizzly Bears and Yasova are
    // P0's own creatures.
    assert_eq!(
        legal,
        [TargetRef::Object(hill_giant), TargetRef::Object(lions)].into(),
        "baloth {baloth:?}, bears {bears:?}, yasova {yasova:?} are not legal"
    );
    act(
        &mut runner,
        GameAction::ChooseTarget {
            target: Some(TargetRef::Object(hill_giant)),
        },
    );
    assert_eq!(runner.state().stack.len(), 1, "the trigger is on the stack");
    YasovaBoard {
        runner,
        yasova,
        hill_giant,
        lions,
        p1_growth,
        p0_lands,
    }
}

/// Passes priority until the stack is empty or a non-priority prompt opens.
fn pass_until_prompt_or_settled(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..DRIVE_CAP {
        if settled(runner) || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            return events;
        }
        events.extend(act(runner, GameAction::PassPriority));
    }
    panic!("the stack never settled: {:?}", runner.state().waiting_for);
}

/// Drives the game (priority passes, an empty attack) into P1's next turn,
/// through P0's cleanup step (CR 514.2).
fn drive_into_next_turn(runner: &mut GameRunner) {
    let turn = runner.state().turn_number;
    for _ in 0..DRIVE_CAP {
        if runner.state().turn_number > turn && runner.state().phase == Phase::Upkeep {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("drive_into_next_turn: unexpected prompt {other:?}"),
        };
        act(runner, action);
    }
    panic!(
        "the next turn's upkeep was never reached: {:?}",
        runner.state().waiting_for
    );
}

/// R5: paying gains control of the chosen creature until end of turn, untaps
/// it and gives it haste.
#[test]
fn yasova_paid_trigger_steals_untaps_and_hastes_the_target_until_end_of_turn() {
    let YasovaBoard {
        mut runner,
        yasova,
        hill_giant,
        lions,
        p0_lands,
        ..
    } = yasova_at_target_prompt();
    pay_yasova(&mut runner, true);
    for land in &p0_lands {
        assert!(
            runner.state().objects[land].tapped,
            "{{1}}{{U/R}}{{U/R}} was paid"
        );
    }
    let giant = &runner.state().objects[&hill_giant];
    assert_eq!(giant.controller, P0, "P0 gains control of Hill Giant");
    assert!(!giant.tapped, "Hill Giant is untapped");
    assert!(giant.has_keyword(&Keyword::Haste), "Hill Giant gains haste");
    assert_eq!(runner.state().objects[&lions].controller, P1);
    assert_eq!(runner.state().objects[&yasova].controller, P0);
    assert_settled(&runner);

    // CR 514.2: "until end of turn" effects end in the cleanup step.
    drive_into_next_turn(&mut runner);
    let giant = &runner.state().objects[&hill_giant];
    assert_eq!(giant.controller, P1, "control returns after cleanup");
    assert!(!giant.has_keyword(&Keyword::Haste));
}

/// R5 sibling: declining to pay changes nothing.
#[test]
fn yasova_declined_payment_leaves_the_target_alone() {
    let YasovaBoard {
        mut runner,
        hill_giant,
        p0_lands,
        ..
    } = yasova_at_target_prompt();
    pay_yasova(&mut runner, false);
    for land in &p0_lands {
        assert!(!runner.state().objects[land].tapped, "nothing was paid");
    }
    let giant = &runner.state().objects[&hill_giant];
    assert_eq!(giant.controller, P1);
    assert!(giant.tapped);
    assert!(!giant.has_keyword(&Keyword::Haste));
    assert_settled(&runner);
}

/// R5 sibling (CR 608.2b; Yasova ruling): the target's power is checked
/// again on resolution. Pumped to 6/6, Hill Giant is no longer a legal
/// target, so the ability does not resolve: no payment prompt, no steal.
#[test]
fn yasova_trigger_does_not_resolve_when_its_target_grows_too_strong() {
    let YasovaBoard {
        mut runner,
        hill_giant,
        p1_growth,
        ..
    } = yasova_at_target_prompt();
    // P0 passes; P1 responds with Giant Growth on Hill Giant.
    act(&mut runner, GameAction::PassPriority);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(p1_growth).target_object(hill_giant).commit();
    assert_eq!(runner.state().stack.len(), 2);
    pass_until_prompt_or_settled_once(&mut runner);
    assert_eq!(runner.state().objects[&p1_growth].zone, Zone::Graveyard);
    assert_eq!(
        runner.state().objects[&hill_giant].power(Reader::Outside),
        Some(6)
    );
    assert_eq!(runner.state().stack.len(), 1, "only the trigger remains");

    pass_until_prompt_or_settled(&mut runner);
    assert_settled(&runner);
    let giant = &runner.state().objects[&hill_giant];
    assert_eq!(giant.controller, P1);
    assert!(giant.tapped);
    assert!(!giant.has_keyword(&Keyword::Haste));
}

/// Passes priority until the top stack entry resolves (the stack shrinks).
fn pass_until_prompt_or_settled_once(runner: &mut GameRunner) {
    let depth = runner.state().stack.len();
    for _ in 0..DRIVE_CAP {
        if runner.state().stack.len() < depth {
            return;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "unexpected prompt {:?}",
            runner.state().waiting_for
        );
        act(runner, GameAction::PassPriority);
    }
    panic!("the top of the stack never resolved");
}

/// Resolves Yasova's trigger and answers its "you may pay {1}{U/R}{U/R}".
fn pay_yasova(runner: &mut GameRunner, accept: bool) {
    pass_until_prompt_or_settled(runner);
    // CR 608.2d: "you may pay" asks the trigger's controller on resolution.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "Yasova's trigger must offer its payment: {:?}",
        runner.state().waiting_for
    );
    act(runner, GameAction::DecideOptionalEffect { accept });
    for _ in 0..DRIVE_CAP {
        match &runner.state().waiting_for {
            WaitingFor::ManaPayment { .. } => {
                act(runner, GameAction::PassPriority);
            }
            WaitingFor::Priority { .. } if !runner.state().stack.is_empty() => {
                act(runner, GameAction::PassPriority);
            }
            _ => return,
        }
    }
}

// ---------------------------------------------------------------------------
// Tamiyo, Compleated Sage (preservation)
// ---------------------------------------------------------------------------

fn chain_has_unimplemented(ability: &engine::types::ability::AbilityDefinition) -> bool {
    matches!(*ability.effect, Effect::Unimplemented { .. })
        || ability
            .sub_ability
            .as_deref()
            .is_some_and(chain_has_unimplemented)
}

/// R8 (preservation): Tamiyo's −7 creates Tamiyo's Notebook as printed (CR
/// 111.4), with both of its quoted abilities.
#[test]
fn tamiyo_minus_seven_creates_a_working_tamiyos_notebook() {
    let db = database();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let tamiyo = scenario
        .add_planeswalker_from_oracle(P0, "Tamiyo, Compleated Sage", "Tamiyo", 7, TAMIYO)
        .id();
    let hill_giant = scenario.add_real_card(P0, "Hill Giant", Zone::Hand, db);
    let mountains: Vec<ObjectId> = (0..2)
        .map(|_| scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db))
        .collect();
    for _ in 0..3 {
        scenario.add_real_card(P0, "Island", Zone::Library, db);
    }
    let mut runner = scenario.build();
    let minus_seven = runner.state().objects[&tamiyo]
        .abilities
        .iter()
        .position(|ability| {
            matches!(*ability.effect, Effect::Token { .. }) && !chain_has_unimplemented(ability)
        })
        .expect("the −7 ability parses into a token creation with no unimplemented clause");
    assert_eq!(
        runner.state().objects[&tamiyo].loyalty(Reader::Outside),
        Some(7)
    );

    let before: HashSet<ObjectId> = runner.state().objects.keys().copied().collect();
    runner.activate(tamiyo, minus_seven).resolve();
    assert_settled(&runner);
    let tokens: Vec<ObjectId> = runner
        .state()
        .objects
        .iter()
        .filter(|(id, object)| !before.contains(id) && object.is_token)
        .map(|(id, _)| *id)
        .collect();
    let [notebook] = tokens.as_slice() else {
        panic!("exactly one token is created: {tokens:?}");
    };
    let notebook = *notebook;
    let token = &runner.state().objects[&notebook];
    assert_eq!(token.name, "Tamiyo's Notebook");
    assert_eq!(token.zone, Zone::Battlefield);
    assert!(token.card_types.supertypes.contains(&Supertype::Legendary));
    assert!(token.card_types.core_types.contains(&CoreType::Artifact));
    assert!(token.card_types.subtypes.iter().any(|s| s == "Book"));
    assert!(token.color.is_empty(), "the token is colorless");
    assert_eq!(
        token.abilities.len(),
        1,
        "one activated ability: {:?}",
        token.abilities
    );

    // "Spells you cast cost {2} less to cast" (CR 601.2f): Hill Giant's
    // {3}{R} is paid with two Mountains.
    runner.cast(hill_giant).resolve();
    assert_eq!(runner.state().objects[&hill_giant].zone, Zone::Battlefield);
    for mountain in &mountains {
        assert!(runner.state().objects[mountain].tapped);
    }
    assert_settled(&runner);

    // "{T}: Draw a card."
    let hand = runner.state().players[0].hand.len();
    runner.activate(notebook, 0).resolve();
    assert_eq!(runner.state().players[0].hand.len(), hand + 1);
    assert!(runner.state().objects[&notebook].tapped);
    assert_settled(&runner);
}

// ---------------------------------------------------------------------------
// Key to the Archive
// ---------------------------------------------------------------------------

/// R9: the enters trigger drafts a card from the spellbook, then its
/// controller discards a card of their choice (CR 608.2c; CR 701.9a +
/// CR 701.9b).
#[test]
fn key_to_the_archive_drafts_then_discards() {
    let db = database();
    let mut scenario = GameScenario::new_with_format(FormatConfig::historic(), 2, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let key = scenario.add_real_card(P0, "Key to the Archive", Zone::Hand, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    for _ in 0..4 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    for player in [P0, P1] {
        for _ in 0..4 {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    assert_eq!(
        runner.state().objects[&key].spellbook.as_deref().unwrap(),
        &KEY_TO_THE_ARCHIVE_SPELLBOOK
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>(),
        "Key to the Archive carries its printed spellbook"
    );

    runner.cast(key).resolve();
    assert_eq!(runner.state().objects[&key].zone, Zone::Battlefield);
    assert!(runner.state().objects[&key].tapped, "it enters tapped");
    let WaitingFor::SpellbookDraft {
        player,
        source_id,
        options,
        ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "the enters trigger must draft: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!((player, source_id), (P0, key));
    assert_eq!(options.len(), 3, "a draft shows three cards: {options:?}");
    let distinct: HashSet<&str> = options.iter().map(String::as_str).collect();
    assert_eq!(distinct.len(), 3, "the offered cards are distinct");
    assert!(distinct
        .iter()
        .all(|name| KEY_TO_THE_ARCHIVE_SPELLBOOK.contains(name)));
    let pick = options[0].clone();
    act(
        &mut runner,
        GameAction::SubmitSpellbookDraft { card: pick.clone() },
    );
    let hand = &runner.state().players[0].hand;
    let drafted = hand
        .iter()
        .copied()
        .find(|id| runner.state().objects[id].name == pick)
        .expect("the drafted card is in P0's hand");

    let WaitingFor::DiscardChoice { player, cards, .. } = &runner.state().waiting_for else {
        panic!(
            "the draft is followed by the discard: {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert!(cards.contains(&drafted) && cards.contains(&bears));
    act(
        &mut runner,
        GameAction::SelectCards {
            cards: vec![drafted],
        },
    );
    assert_eq!(runner.state().objects[&drafted].zone, Zone::Graveyard);
    assert_eq!(runner.state().objects[&bears].zone, Zone::Hand);
    assert_settled(&runner);
}

/// Pinned MTGJSON AtomicCards (5.3.0+20261021) records, parsed at test time
/// by the current parser (see the module doc).
const PINNED_ATOMIC: &str = r#"[
{"name":"Rampant Rejuvenator","type":"Creature — Plant Hydra","types":["Creature"],"subtypes":["Plant","Hydra"],"supertypes":[],"layout":"normal","text":"This creature enters with two +1/+1 counters on it.\nWhen this creature dies, search your library for up to X basic land cards, where X is this creature's power, put them onto the battlefield, then shuffle.","manaCost":"{3}{G}","manaValue":4.0,"power":"0","toughness":"0","colors":["G"],"colorIdentity":["G"],"identifiers":{"scryfallOracleId":"b5f5d6e3-e72e-40a5-a5c7-410617b6f933"},"legalities":{}},
{"name":"Bayou","type":"Land — Swamp Forest","types":["Land"],"subtypes":["Swamp","Forest"],"supertypes":[],"layout":"normal","text":"({T}: Add {B} or {G}.)","manaValue":0.0,"colors":[],"colorIdentity":["B","G"],"identifiers":{"scryfallOracleId":"b76d1ae6-ad1d-4bac-b4c3-2e03e0e84d9b"},"legalities":{}},
{"name":"Sisay, Weatherlight Captain","type":"Legendary Creature — Human Soldier","types":["Creature"],"subtypes":["Human","Soldier"],"supertypes":["Legendary"],"layout":"normal","text":"Sisay gets +1/+1 for each color among other legendary permanents you control.\n{W}{U}{B}{R}{G}: Search your library for a legendary permanent card with mana value less than Sisay's power, put that card onto the battlefield, then shuffle.","manaCost":"{2}{W}","manaValue":3.0,"power":"2","toughness":"2","colors":["W"],"colorIdentity":["B","G","R","U","W"],"identifiers":{"scryfallOracleId":"fb777610-7562-4d9d-8497-62c562e6d7cb"},"legalities":{}},
{"name":"Yasova Dragonclaw","type":"Legendary Creature — Human Warrior","types":["Creature"],"subtypes":["Human","Warrior"],"supertypes":["Legendary"],"layout":"normal","text":"Trample\nAt the beginning of combat on your turn, you may pay {1}{U/R}{U/R}. If you do, gain control of target creature an opponent controls with power less than Yasova Dragonclaw's power until end of turn, untap that creature, and it gains haste until end of turn.","manaCost":"{2}{G}","manaValue":3.0,"power":"4","toughness":"2","colors":["G"],"colorIdentity":["G","R","U"],"keywords":["Trample"],"identifiers":{"scryfallOracleId":"75dc0995-f89e-4a2c-b30b-9b5a07c21183"},"legalities":{}},
{"name":"Key to the Archive","type":"Artifact","types":["Artifact"],"subtypes":[],"supertypes":[],"layout":"normal","text":"This artifact enters tapped.\nWhen this artifact enters, draft a card from this artifact's spellbook, then discard a card.\n{T}: Add two mana in any combination of colors.","manaCost":"{4}","manaValue":4.0,"colors":[],"colorIdentity":[],"keywords":["Draft from a spellbook"],"relatedCards":{"spellbook":["Approach of the Second Sun","Claim the Firstborn","Counterspell","Day of Judgment","Demonic Tutor","Despark","Doom Blade","Electrolyze","Growth Spiral","Krosan Grip","Lightning Bolt","Lightning Helix","Putrefy","Regrowth","Time Warp"]},"identifiers":{"scryfallOracleId":"16cdfb7f-43af-4561-bfff-1c8477c73990"},"legalities":{"historic":"Legal"}},
{"name":"Claim the Firstborn","type":"Sorcery","types":["Sorcery"],"subtypes":[],"supertypes":[],"layout":"normal","text":"Gain control of target creature with mana value 3 or less until end of turn. Untap that creature. It gains haste until end of turn.","manaCost":"{R}","manaValue":1.0,"colors":["R"],"colorIdentity":["R"],"identifiers":{"scryfallOracleId":"9bb82829-05e8-4cdd-91e4-b837a620bfc8"},"legalities":{"historic":"Legal"}},
{"name":"Despark","type":"Instant","types":["Instant"],"subtypes":[],"supertypes":[],"layout":"normal","text":"Exile target permanent with mana value 4 or greater.","manaCost":"{W}{B}","manaValue":2.0,"colors":["B","W"],"colorIdentity":["B","W"],"identifiers":{"scryfallOracleId":"bd16434d-55ea-4c5a-a9ef-752971a4af16"},"legalities":{"historic":"Legal"}},
{"name":"Putrefy","type":"Instant","types":["Instant"],"subtypes":[],"supertypes":[],"layout":"normal","text":"Destroy target artifact or creature. It can't be regenerated.","manaCost":"{1}{B}{G}","manaValue":3.0,"colors":["B","G"],"colorIdentity":["B","G"],"identifiers":{"scryfallOracleId":"9b271430-f53d-42d6-a547-2f286dd9bcb6"},"legalities":{"historic":"Legal"}}
]"#;
