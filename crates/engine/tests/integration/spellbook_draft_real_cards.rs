//! Real-card runtime coverage for Alchemy spellbooks (digital-only; the
//! Comprehensive Rules have no entry for spellbooks, drafting or conjuring).
//!
//! Every card here is a printed card loaded from the card-data fixture, and
//! every spellbook is the card's real MTGJSON `relatedCards.spellbook` list —
//! no test seeds a spellbook. Tests choose from the presented `options`; none
//! hardcodes which entries a draft offers.
//!
//! Cards (verbatim Oracle text, MTGJSON AtomicCards):
//!
//! * Arms Scavenger — "At the beginning of your upkeep, draft a card from Arms
//!   Scavenger's spellbook, then exile it. Until end of turn, you may play that
//!   card.\nEquip abilities you activate cost {1} less to activate."
//! * Tibalt, Wicked Tormentor — "[+1]: Add {R}{R}. Draft a card from Tibalt,
//!   Wicked Tormentor's spellbook, then exile it. Until end of turn, you may
//!   cast that card.\n[+1]: Tibalt, Wicked Tormentor deals 4 damage to target
//!   creature or planeswalker unless its controller has Tibalt deal 4 damage
//!   to them. If they do, you may discard a card. If you do, draw a
//!   card.\n[−X]: Create X 1/1 red Devil creature tokens with "When this
//!   creature dies, it deals 1 damage to any target.""
//! * Kayla's Kindling — "When Kayla's Kindling enters, it deals 2 damage to
//!   any target.\nAt the beginning of your upkeep, draft a card from Kayla's
//!   Kindling's spellbook and exile it. Until end of turn, you may cast that
//!   card."
//! * The War Doctor — "Whenever one or more other permanents phase out and
//!   whenever one or more other cards are put into exile from anywhere, put a
//!   time counter on The War Doctor.\nWhenever The War Doctor attacks, it deals
//!   damage equal to the number of time counters on it to any target. If a
//!   creature dealt damage this way would die this turn, exile it instead."
//! * Follow the Tracks — "Conjure a card of your choice from Follow the
//!   Tracks's spellbook onto the battlefield."
//! * Goblin Influx Array — "Goblin spells you cast cost {R} less to cast. (If
//!   it doesn't require {R}, it costs {1} less to cast.)\nAt the beginning of
//!   your end step, conjure a random card from Goblin Influx Array's spellbook
//!   into your hand."
//! * Quasiduplicate — "Create a token that's a copy of target creature you
//!   control.\nJump-start (You may cast this card from your graveyard by
//!   discarding a card in addition to paying its other costs. Then exile this
//!   card.)"
//! * Key to the Archive — "This artifact enters tapped.\nWhen this artifact
//!   enters, draft a card from Key to the Archive's spellbook, then discard a
//!   card.\n{T}: Add two mana in any combination of colors."
//! * Sculpting Steel — "You may have this artifact enter as a copy of any
//!   artifact on the battlefield."
//! * Disenchant — "Destroy target artifact or enchantment."
//! * Cyber Conversion — "Turn target creature face down. It's a 2/2 Cyberman
//!   artifact creature."
//! * Shock — "Shock deals 2 damage to any target."
//! * Blood Age Muster — "Whenever one or more cards leave your graveyard, conjure
//!   a random card from Blood Age Muster's spellbook onto the battlefield. Its
//!   base power and toughness perpetually become 2/2. This ability triggers only
//!   once each turn."
//! * Locus of Enlightenment — "Locus of Enlightenment has each activated ability
//!   of the exiled cards used to craft it. You may activate each of those
//!   abilities only once each turn.\nWhenever you activate an ability that isn't
//!   a mana ability, copy it. You may choose new targets for the copy."
//! * Sliver Weftwinder — "Sliver cards in your hand have warp {3}.\nSliver
//!   creatures you control have "When this creature enters, conjure a random card
//!   from the Slivers Spellbook into the top five cards of your library at random,
//!   then draw a card."\nWarp {3}"
//! * Emmara, Voice of the Conclave — "Convoke\nWhen Emmara, Voice of the
//!   Conclave enters, draft a card from Emmara, Voice of the Conclave's
//!   spellbook."
//! * Eumidian Lifeseed — "When this artifact enters, draft a card from Eumidian
//!   Lifeseed's spellbook.\n{T}: Add one mana of any color. Spend this mana only
//!   to activate abilities of land sources."
//! * Drover of the Swine — "When Drover of the Swine enters, choose one —\n•
//!   Conjure a card of your choice from the Three Pigs spellbook onto the
//!   battlefield.\n• Return up to three target Boar creature cards with different
//!   names from your graveyard to the battlefield."
//! * Xander's Wake — "Whenever one or more creatures you control die, draft a card
//!   from Xander's Wake's spellbook. This ability triggers only once each turn."
//! * Flash — "You may put a creature card from your hand onto the battlefield. If
//!   you do, sacrifice it unless you pay its mana cost reduced by {2}."
//! * Mystic Reflection — "Choose target nonlegendary creature. The next time one or
//!   more creatures or planeswalkers enter this turn, they enter as copies of the
//!   chosen creature.\nForetell {U}"
//! * Agatha's Soul Cauldron — "You may spend mana as though it were mana of any
//!   color to activate abilities of creatures you control.\nCreatures you control
//!   with +1/+1 counters on them have all activated abilities of all creature
//!   cards exiled with Agatha's Soul Cauldron.\n{T}: Exile target card from a
//!   graveyard. When a creature card is exiled this way, put a +1/+1 counter on
//!   target creature you control."
//! * Mirrorweave — "Each other creature becomes a copy of target nonlegendary
//!   creature until end of turn."
//! * Basic lands (Forest, Island, Mountain) for mana and library padding.
//!
//! A draft ("draft a card from X's spellbook") offers three distinct entries
//! of the book chosen at random and the controller picks one; "a card of your
//! choice" offers the whole book; "a random card" picks with no prompt. The
//! exile riders are read literally (CR 608.2c, instructions in the order
//! written): the card is drafted into hand, then exiled from hand.

use engine::game::casting::{can_activate_ability_now, can_cast_object_now};
use engine::game::layers::evaluate_layers;
use engine::game::merge::MergeSide;
use engine::game::object_reads::Reader;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;

use serde_json::Value;

use engine::game::printed_cards::{
    intrinsic_copiable_values, printed_ref_from_face,
    rehydrate_game_from_card_db_with_finalization, CardDbRehydrationFinalization,
};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{
    CardPlayMode, CastingPermission, ChoiceType, ChosenAttribute, ContinuousModification,
    CopyTargetPurpose, Duration, Effect, EffectKind, TargetFilter, TargetRef,
};
use engine::types::ability_visit::{visit_ability_def, visit_trigger};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastPaymentMode, CastingVariant, ExileLink, ExileLinkKind, GameState, ManaChoice, PayCostKind,
    PendingLiminalEntryResume, PersistedGameState, PersistedRestoreError,
    PersistedRestoreFinalization, ReplacementChoiceKind, ShardChoice, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{
    ManaColor, ManaCost, ManaCostShard, ManaRestriction, ManaType, ManaUnit,
};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::proposed_event::ProposedEvent;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

type CardDatabase = engine::database::CardDatabase;

/// Fixed seed: the game RNG is deterministic, so every draft offer below is
/// reproducible.
const SEED: u64 = 7;

/// Arms Scavenger's spellbook (MTGJSON `relatedCards.spellbook`).
const ARMS_SCAVENGER_SPELLBOOK: [&str; 15] = [
    "Boots of Speed",
    "Ceremonial Knife",
    "Cliffhaven Kitesail",
    "Colossus Hammer",
    "Dueling Rapier",
    "Goldvein Pick",
    "Jousting Lance",
    "Mask of Immolation",
    "Mirror Shield",
    "Relic Axe",
    "Rogue's Gloves",
    "Scavenged Blade",
    "Shield of the Realm",
    "Spare Dagger",
    "Tormentor's Helm",
];

/// Tibalt, Wicked Tormentor's spellbook (MTGJSON `relatedCards.spellbook`).
const TIBALT_WICKED_TORMENTOR_SPELLBOOK: [&str; 15] = [
    "Brimstone Vandal",
    "Chained Brute",
    "Charmbreaker Devils",
    "Devil's Play",
    "Festival Crasher",
    "Forge Devil",
    "Frenzied Devils",
    "Havoc Jester",
    "Hellrider",
    "Hobblefiend",
    "Pitchburn Devils",
    "Sin Prodder",
    "Spiteful Prankster",
    "Tibalt's Rager",
    "Torch Fiend",
];

/// Kayla's Kindling's spellbook (MTGJSON `relatedCards.spellbook`).
const KAYLAS_KINDLING_SPELLBOOK: [&str; 15] = [
    "Abrade",
    "Banefire",
    "Cleansing Wildfire",
    "Crackle with Power",
    "Dualcaster Mage",
    "Electrodominance",
    "Explosive Singularity",
    "Guttersnipe",
    "Lightning Bolt",
    "Seasoned Pyromancer",
    "Siege-Gang Commander",
    "Terror of the Peaks",
    "Unexpected Windfall",
    "Volcanic Fallout",
    "Young Pyromancer",
];

/// Follow the Tracks's spellbook (MTGJSON `relatedCards.spellbook`).
const FOLLOW_THE_TRACKS_SPELLBOOK: [&str; 5] = [
    "Gate of the Black Dragon",
    "Gate to Manorborn",
    "Gate to Seatower",
    "Gate to the Citadel",
    "Gate to Tumbledown",
];

/// Goblin Influx Array's spellbook (MTGJSON `relatedCards.spellbook`).
const GOBLIN_INFLUX_ARRAY_SPELLBOOK: [&str; 15] = [
    "Battle Cry Goblin",
    "Beetleback Chief",
    "Brash Taunter",
    "Ember Hauler",
    "Fanatical Firebrand",
    "Goblin Arsonist",
    "Goblin Chieftain",
    "Goblin Instigator",
    "Goblin Trashmaster",
    "Goblin Warchief",
    "Legion Warboss",
    "Reckless Ringleader",
    "Relic Robber",
    "Skirk Prospector",
    "Wily Goblin",
];

/// Tibalt's spellbook entries castable with the {R}{R} his +1 adds that also
/// survive on a creature-less board: none has an enters trigger, a cast
/// condition or a target. Forge Devil is excluded — its enters trigger must
/// target itself on such a board and it dies (CR 704.5g).
const TIBALT_RR_CASTABLE: [&str; 5] = [
    "Chained Brute",
    "Festival Crasher",
    "Hobblefiend",
    "Tibalt's Rager",
    "Torch Fiend",
];

/// Library padding per player, so no draw step decks a player.
const LIBRARY_PAD: usize = 8;

/// Upper bound on single actions a drive may take; a turn cycle needs far fewer.
const DRIVE_CAP: usize = 200;

/// A Historic (Arena) game at `phase` of P0's turn with both libraries padded
/// with real basic lands.
fn scenario(phase: Phase, db: &CardDatabase) -> GameScenario {
    scenario_with_seed(phase, db, SEED)
}

fn scenario_with_seed(phase: Phase, db: &CardDatabase, seed: u64) -> GameScenario {
    let mut scenario = GameScenario::new_with_format(FormatConfig::historic(), 2, seed);
    scenario.at_phase(phase);
    for player in [P0, P1] {
        for _ in 0..LIBRARY_PAD {
            scenario.add_real_card(player, "Island", Zone::Library, db);
        }
    }
    scenario
}

/// MTGJSON AtomicCards (5.3.0+20261124) omits these digital faces from the
/// committed integration subset. Parse their printed records at test time.
fn battlefield_spellbook_database() -> &'static CardDatabase {
    battlefield_spellbook_database_arc()
}

fn battlefield_spellbook_database_arc() -> &'static std::sync::Arc<CardDatabase> {
    use engine::database::{mtgjson::AtomicCard, synthesis::build_oracle_face};
    use std::sync::OnceLock;

    static DATABASE: OnceLock<std::sync::Arc<CardDatabase>> = OnceLock::new();
    DATABASE.get_or_init(|| {
        let names = [
            "Forest",
            "Island",
            "Swamp",
            "Spelunking",
            "Lotus Cobra",
            "Containment Priest",
            "Elemental Bond",
            "Evendo, Waking Haven",
            "Uthros, Titanic Godcore",
            "Barkhide Troll",
            "Adaptive Automaton",
            "Anointed Peacekeeper",
            "Consider",
            "Glorious Anthem",
            "Llanowar Elves",
            "Mystic Reflection",
            "Opt",
            "Ornithopter",
            "Plains",
            "Hardened Scales",
            "Doubling Season",
            "Murder",
            "Cling to Dust",
            "Rhythm of the Wild",
            "Stonebound Mentor",
            "Diamond Mare",
            "Clone",
            "Copy Enchantment",
            "Grizzly Bears",
            "Kalitas, Traitor of Ghet",
            "Leyline of the Void",
            "Wrath of God",
            STEEL,
        ]
        .map(str::to_owned)
        .into_iter()
        .collect();
        let json = shared_card_db()
            .expect("the committed card fixture")
            .export_subset_json(&names);
        let mut records: serde_json::Map<String, serde_json::Value> =
            serde_json::from_str(&json).expect("the fixture exports named faces");
        let atomic_cards: Vec<AtomicCard> =
            serde_json::from_str(BATTLEFIELD_SPELLBOOK_ATOMIC).expect("pinned MTGJSON records");
        for card in &atomic_cards {
            let mut face = build_oracle_face(card, card.identifiers.scryfall_oracle_id.clone());
            face.metadata.spellbook = card.related_cards.spellbook.clone();
            records.insert(
                card.name.to_lowercase(),
                serde_json::to_value(face).unwrap(),
            );
        }
        CardDatabase::from_json_str(&serde_json::Value::Object(records).to_string())
            .unwrap()
            .into()
    })
}

const PLANETS: [&str; 5] = [
    "Adagia, Windswept Bastion",
    "Evendo, Waking Haven",
    "Kavaron, Memorial World",
    "Susur Secundi, Void Altar",
    "Uthros, Titanic Godcore",
];
const SUSUR: &str = "Susur Secundi, Void Altar";

fn brood_draft(
    spelunking_owner: Option<PlayerId>,
    cobra: bool,
) -> (GameRunner, ObjectId, Option<ObjectId>) {
    let db = battlefield_spellbook_database();
    for seed in 0..32 {
        let mut game = scenario_with_seed(Phase::PreCombatMain, db, seed);
        let brood = game.add_real_card(P0, "Brood Astronomer", Zone::Hand, db);
        let sacrifice = game.add_real_card(P0, "Island", Zone::Battlefield, db);
        for _ in 0..3 {
            game.add_real_card(P0, "Forest", Zone::Battlefield, db);
        }
        let spelunking = spelunking_owner
            .map(|owner| game.add_real_card(owner, "Spelunking", Zone::Battlefield, db));
        if cobra {
            game.add_real_card(P0, "Lotus Cobra", Zone::Battlefield, db);
        }
        let mut runner = build(game, db);
        assert_real_spellbook(&runner, brood, &PLANETS);
        let outcome = runner.cast(brood).commit().stop_at_optional().resolve();
        assert!(
            matches!(
                outcome.final_waiting_for(),
                WaitingFor::OptionalEffectChoice { .. }
            ),
            "expected Brood Astronomer's optional ETB, got {:?}",
            outcome.final_waiting_for(),
        );
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
        let WaitingFor::EffectZoneChoice {
            cards,
            effect_kind: EffectKind::Sacrifice,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected Brood Astronomer's sacrifice, got {:?}",
                runner.state().waiting_for
            );
        };
        assert!(cards.contains(&sacrifice));
        runner
            .act(GameAction::SelectCards {
                cards: vec![sacrifice],
            })
            .unwrap();
        assert_eq!(runner.state().objects[&sacrifice].zone, Zone::Graveyard);
        let (player, source, offered) = pending_draft(runner.state());
        assert_eq!((player, source), (P0, brood));
        assert_three_card_offer(&offered, &PLANETS);
        if offered.iter().any(|card| card == SUSUR) {
            return (runner, brood, spelunking);
        }
    }
    panic!("the real draft never offered Susur");
}

fn outside_game_entry_receipts(events: &[GameEvent], id: ObjectId, destination: Zone) {
    assert_eq!(
        events
            .iter()
            .filter(|event| matches!(
                event, GameEvent::ObjectConjured { object_id, .. } if *object_id == id
            ))
            .count(),
        1
    );
    assert_eq!(events.iter().filter(|event| matches!(
        event, GameEvent::ZoneChanged { object_id, from: None, to, record }
            if *object_id == id && *to == destination && record.entered_incarnation.is_some()
    )).count(), 1);
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::TokenCreated { .. })));
}

fn saved_game_runner(runner: &GameRunner) -> GameRunner {
    let json = serde_json::to_string(runner.state()).expect("entry state serializes");
    GameRunner::from_state(serde_json::from_str(&json).expect("entry state restores"))
}

#[test]
fn brood_astronomer_orders_printed_tap_and_untap_replacements() {
    for spelunking_first in [false, true] {
        let (mut runner, brood, spelunking) = brood_draft(Some(P0), false);
        let spelunking = spelunking.unwrap();
        assert!(runner
            .act(GameAction::SubmitSpellbookDraft {
                card: "Forest".into()
            })
            .is_err());
        assert!(at_draft(runner.state()));
        let events = submit(&mut runner, SUSUR);
        assert!(events
            .iter()
            .all(|event| !matches!(event, GameEvent::ObjectConjured { .. })));
        let state = runner.state();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ));
        let pending = state.pending_replacement.as_ref().unwrap();
        let entry_ref = pending.proposed.affected_object_id().unwrap();
        assert!(state.liminal_entries.contains_key(&entry_ref));
        assert!(!state.objects.contains_key(&entry_ref));
        assert!(!state.battlefield.contains(&entry_ref));
        assert_eq!(
            pending
                .candidates
                .iter()
                .map(|candidate| candidate.source)
                .collect::<HashSet<_>>(),
            HashSet::from([entry_ref, spelunking]),
        );
        let first = if spelunking_first {
            spelunking
        } else {
            entry_ref
        };
        let index = pending
            .candidates
            .iter()
            .position(|candidate| candidate.source == first)
            .unwrap();
        let result = runner.act(GameAction::ChooseReplacement { index }).unwrap();
        outside_game_entry_receipts(&result.events, entry_ref, Zone::Battlefield);
        assert_eq!(runner.state().objects[&entry_ref].tapped, spelunking_first);
        assert!(!runner.state().objects[&brood].tapped);
        assert_eq!(runner.state().last_created_token_ids, vec![entry_ref]);
        assert!(settled(runner.state()), "{:?}", runner.state().waiting_for);
    }
}

#[test]
fn brood_astronomer_without_a_friendly_spelunking_enters_the_planet_tapped() {
    for spelunking_owner in [None, Some(P1)] {
        let (mut runner, brood, _) = brood_draft(spelunking_owner, false);
        let events = submit(&mut runner, SUSUR);
        let entry_ref = object_named(runner.state(), SUSUR);
        outside_game_entry_receipts(&events, entry_ref, Zone::Battlefield);
        assert!(runner.state().objects[&entry_ref].tapped);
        assert!(!runner.state().objects[&brood].tapped);
    }
}

#[test]
fn brood_astronomer_restores_ordering_and_notifies_landfall_once() {
    let (mut runner, _, _) = brood_draft(Some(P0), true);
    submit(&mut runner, SUSUR);
    let opponent = filter_state_for_viewer(runner.state(), P1);
    assert!(opponent.liminal_entries.is_empty());
    assert!(opponent.pending_replacement.is_none());
    assert!(matches!(
        &opponent.waiting_for,
        WaitingFor::ReplacementChoice { candidates, .. } if candidates.iter().all(|option| option.source_name != SUSUR)
    ));
    let mut runner = saved_game_runner(&runner);
    let pending = runner.state().pending_replacement.as_ref().unwrap();
    let entry_ref = pending.proposed.affected_object_id().unwrap();
    let index = pending
        .candidates
        .iter()
        .position(|candidate| candidate.source == entry_ref)
        .unwrap();
    let result = runner.act(GameAction::ChooseReplacement { index }).unwrap();
    outside_game_entry_receipts(&result.events, entry_ref, Zone::Battlefield);
    let cobra = object_named(runner.state(), "Lotus Cobra");
    assert_eq!(
        runner
            .state()
            .stack
            .iter()
            .filter(|entry| entry.source_id == cobra)
            .count(),
        1
    );
    assert!(!runner.state().objects[&entry_ref].tapped);
    drive_until(&mut runner, |state| {
        matches!(
            state.waiting_for,
            WaitingFor::ChooseManaColor { player: P0, .. }
        )
    });
    let before = runner.state().players[0]
        .mana_pool
        .count_color(ManaType::Green);
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Green),
            count: 1,
        })
        .unwrap();
    assert_eq!(
        runner.state().players[0]
            .mana_pool
            .count_color(ManaType::Green),
        before + 1
    );
    assert!(settled(runner.state()));
}

const GARRUK: &str = "Garruk, Wrath of the Wilds";
const TROLL: &str = "Barkhide Troll";
const AUTOMATON: &str = "Adaptive Automaton";
const PEACEKEEPER: &str = "Anointed Peacekeeper";
const MIRROR_IMAGE: &str = "Mirror Image";
const DIAMOND_MARE: &str = "Diamond Mare";
/// Textless free instants that differ only in color.
const COLOR_PROBES: [(&str, Option<ManaColor>); 4] = [
    ("Red Probe", Some(ManaColor::Red)),
    ("Green Probe", Some(ManaColor::Green)),
    ("Blue Probe", Some(ManaColor::Blue)),
    ("Colorless Probe", None),
];

fn garruk_draft(extra: &[&str], donor: Option<&str>) -> (GameRunner, ObjectId, Option<ObjectId>) {
    let db = battlefield_spellbook_database();
    for seed in 0..64 {
        let mut game = scenario_with_seed(Phase::PreCombatMain, db, seed);
        let garruk = game.add_real_card(P0, GARRUK, Zone::Battlefield, db);
        for name in extra {
            game.add_real_card(P0, name, Zone::Battlefield, db);
        }
        let spells = donor.map(|donor| {
            let original = game.add_real_card(P0, donor, Zone::Hand, db);
            if donor == MIRROR_IMAGE {
                game.add_real_card(P0, AUTOMATON, Zone::Hand, db);
                game.add_real_card(P0, "Glorious Anthem", Zone::Battlefield, db);
            }
            if donor == DIAMOND_MARE {
                for (name, color) in COLOR_PROBES {
                    game.add_spell_to_hand_from_oracle(P0, name, true, "")
                        .with_color(color.into_iter().collect());
                }
            }
            if donor == PEACEKEEPER {
                game.add_real_card(P1, "Consider", Zone::Hand, db);
                game.add_real_card(P1, "Opt", Zone::Hand, db);
                game.add_real_card(P1, "Island", Zone::Battlefield, db);
                game.add_real_card(P0, "Plains", Zone::Battlefield, db);
            }
            let reflection = game.add_real_card(P0, "Mystic Reflection", Zone::Hand, db);
            game.add_real_card(P0, "Murder", Zone::Hand, db);
            game.add_real_card(P0, "Ornithopter", Zone::Hand, db);
            for _ in 0..9 {
                game.add_real_card(P0, "Island", Zone::Battlefield, db);
            }
            for _ in 0..3 {
                game.add_real_card(P0, "Swamp", Zone::Battlefield, db);
            }
            (original, reflection)
        });
        let mut runner = build(game, db);
        if let (Some(donor), Some((original, reflection))) = (donor, spells) {
            runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
            match donor {
                PEACEKEEPER => {
                    runner.cast(original).resolve();
                    choose_named(&mut runner, &ChoiceType::opponent(), &P1.0.to_string());
                    choose_card_name(&mut runner, "Consider");
                }
                MIRROR_IMAGE => {
                    let automaton = object_named(runner.state(), AUTOMATON);
                    runner.cast(automaton).resolve();
                    choose_construct(&mut runner);
                    runner.cast(original).replacement_choice(1).resolve();
                    assert_eq!(runner.state().objects[&original].name, MIRROR_IMAGE);
                    assert_eq!(runner.state().objects[&original].zone, Zone::Battlefield);
                }
                AUTOMATON => {
                    runner.cast(original).resolve();
                    choose_construct(&mut runner);
                }
                DIAMOND_MARE => {
                    runner.cast(original).resolve();
                    choose_named(&mut runner, &ChoiceType::Color { excluded: vec![] }, "Red");
                }
                _ => unreachable!("unsupported reflection witness"),
            }
            assert!(settled(runner.state()));
            runner.cast(reflection).target_object(original).resolve();
            assert!(settled(runner.state()), "{:?}", runner.state().waiting_for);
        }
        runner.activate(garruk, 1).resolve();
        let (player, source, offered) = pending_draft(runner.state());
        assert_eq!((player, source), (P0, garruk));
        if offered.iter().any(|name| name == TROLL) {
            return (runner, garruk, spells.map(|(id, _)| id));
        }
    }
    panic!("the real Garruk draft never offered Barkhide Troll");
}

/// CR 607.2d + CR 707.6: a drafted Barkhide Troll that enters as a copy of
/// Diamond Mare (Mystic Reflection) is asked for a color of its own, and the
/// copied trigger reads that answer, not the donor's.
#[test]
fn drafted_copy_reads_its_own_color_choice() {
    let (mut runner, _, donor) = garruk_draft(&[], Some(DIAMOND_MARE));
    let donor = donor.expect("the donor Mare");
    submit(&mut runner, TROLL);
    choose_named(
        &mut runner,
        &ChoiceType::Color { excluded: vec![] },
        "Green",
    );
    assert!(settled(runner.state()), "{:?}", runner.state().waiting_for);
    let entrant = runner
        .state()
        .objects
        .values()
        .find(|object| {
            object.zone == Zone::Battlefield && object.name == DIAMOND_MARE && object.id != donor
        })
        .expect("the drafted card entered as a Mare")
        .id;

    let mut seen = Vec::new();
    for (name, _) in COLOR_PROBES {
        let probe = object_named(runner.state(), name);
        let card_id = runner.state().objects[&probe].card_id;
        runner
            .act(GameAction::CastSpell {
                object_id: probe,
                card_id,
                targets: Vec::new(),
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("cast the probe");
        if let WaitingFor::OrderTriggers { triggers, .. } = &runner.state().waiting_for {
            let order = (0..triggers.len()).collect();
            runner
                .act(GameAction::OrderTriggers { order })
                .expect("order the triggers");
        }
        let fired = |id| {
            runner
                .state()
                .stack
                .iter()
                .any(|entry| entry.source_id == id)
        };
        seen.push((name, fired(donor), fired(entrant)));
        runner.advance_until_stack_empty();
    }
    assert_eq!(
        seen,
        [
            ("Red Probe", true, false),
            ("Green Probe", false, true),
            ("Blue Probe", false, false),
            ("Colorless Probe", false, false),
        ],
        "(probe, donor fired, entrant fired)"
    );
}

fn choose_named(runner: &mut GameRunner, expected: &ChoiceType, choice: &str) -> Vec<GameEvent> {
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::NamedChoice {
            choice_type, player: P0, ..
        } if std::mem::discriminant(choice_type) == std::mem::discriminant(expected)),
        "expected named choice {expected:?}, got {:?}",
        runner.state().waiting_for,
    );
    runner
        .act(GameAction::ChooseOption {
            choice: choice.to_owned(),
        })
        .unwrap()
        .events
}

fn choose_construct(runner: &mut GameRunner) {
    choose_named(
        runner,
        &ChoiceType::CreatureType {
            options: Vec::new(),
        },
        "Construct",
    );
}

fn choose_card_name(runner: &mut GameRunner, name: &str) -> Vec<GameEvent> {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::NamedChoice {
                choice_type: ChoiceType::CardName { .. },
                player: P0,
                ..
            }
        ),
        "expected a card-name choice, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseOption {
            choice: name.to_owned(),
        })
        .unwrap()
        .events
}

fn pending_spellbook_entry_child(runner: &GameRunner) -> ObjectId {
    let state = runner.state();
    let Some(PendingLiminalEntryResume::OutsideGameCard {
        source_id,
        player: P0,
        event,
        ..
    }) = &state.pending_liminal_entry_resume
    else {
        panic!(
            "expected an outside-game child resume over {:?}",
            state.waiting_for
        );
    };
    assert!(
        matches!(event, ProposedEvent::OutsideGameCardEntry { entry_ref, .. }
        if entry_ref == source_id)
    );
    assert!(state.liminal_entries.contains_key(source_id));
    assert!(!state.objects.contains_key(source_id));
    assert!(!state.battlefield.contains(source_id));
    *source_id
}

fn assert_entry_unpublished(events: &[GameEvent], id: ObjectId) {
    assert!(events.iter().all(|event| !matches!(event,
        GameEvent::ObjectConjured { object_id, .. } | GameEvent::ZoneChanged { object_id, .. }
        if *object_id == id
    )));
}

fn assert_reflection_spent(runner: &mut GameRunner) {
    let creature = object_named(runner.state(), "Ornithopter");
    runner.cast(creature).resolve();
    let card = &runner.state().objects[&creature];
    assert_eq!(card.name, "Ornithopter");
    assert_eq!(card.zone, Zone::Battlefield);
    assert!(settled(runner.state()));
}

#[test]
fn spellbook_creature_is_redirected_to_exile_by_containment_priest() {
    let (mut runner, _, _) = garruk_draft(&["Containment Priest"], None);
    let priest = object_named(runner.state(), "Containment Priest");
    let mut events = submit(&mut runner, TROLL);
    if let Some(pending) = &runner.state().pending_replacement {
        // The Priest's redirect competes with Barkhide Troll's own counter.
        let index = pending
            .candidates
            .iter()
            .position(|candidate| candidate.source == priest)
            .unwrap();
        events.extend(
            runner
                .act(GameAction::ChooseReplacement { index })
                .unwrap()
                .events,
        );
    }
    let id = object_named(runner.state(), TROLL);
    assert_eq!(runner.state().objects[&id].zone, Zone::Exile);
    assert!(!runner.state().objects[&id].is_token);
    outside_game_entry_receipts(&events, id, Zone::Exile);
    assert!(!runner.state().battlefield.contains(&id));
    assert!(settled(runner.state()));
}

#[test]
fn spellbook_entry_copy_restores_its_own_name_choice_and_keeps_the_drafted_base() {
    let (mut runner, _, original) = garruk_draft(&[], Some(AUTOMATON));
    let original = original.unwrap();
    let events = submit(&mut runner, TROLL);
    let WaitingFor::NamedChoice {
        source: Some(source),
        player: P0,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected Adaptive Automaton's entry choice, got {:?}",
            runner.state().waiting_for
        );
    };
    let id = source.prompt.identity.reference.object_id;
    assert_ne!(original, id);
    assert!(runner.state().liminal_entries.contains_key(&id));
    assert!(!runner.state().objects.contains_key(&id));
    assert!(!events
        .iter()
        .any(|event| matches!(event, GameEvent::ObjectConjured { .. })));
    let mut runner = saved_game_runner(&runner);
    let result = runner
        .act(GameAction::ChooseOption {
            choice: "Elf".into(),
        })
        .unwrap();
    outside_game_entry_receipts(&result.events, id, Zone::Battlefield);
    let state = runner.state();
    let copy = &state.objects[&id];
    assert_eq!(copy.name, "Adaptive Automaton");
    assert!(!copy.is_token);
    assert_ne!(
        copy.chosen_attributes,
        state.objects[&original].chosen_attributes
    );
    assert!(format!("{:?}", copy.chosen_attributes).contains("Elf"));
    assert!(format!("{:?}", state.objects[&original].chosen_attributes).contains("Construct"));
    assert!(state.pending_liminal_entry_resume.is_none());
    assert!(state.liminal_entries.is_empty());
    assert!(settled(state));
    assert_reflection_spent(&mut runner);

    // CR 400.7 + CR 707.2: a real move ends the current copy modification.
    let murder = object_named(runner.state(), "Murder");
    runner.cast(murder).target_object(id).resolve();
    let moved = &runner.state().objects[&id];
    assert_eq!(moved.zone, Zone::Graveyard);
    assert_eq!(moved.name, TROLL);
}

#[test]
fn spellbook_entry_restores_the_copied_peacekeepers_own_name_and_cast_tax() {
    let (mut runner, _, original) = garruk_draft(&[], Some(PEACEKEEPER));
    let original = original.unwrap();
    let opt = object_named(runner.state(), "Opt");
    let consider = object_named(runner.state(), "Consider");
    let cost = |runner: &GameRunner, spell, generic| {
        assert_eq!(
            engine::game::casting::effective_spell_cost(runner.state(), P1, spell),
            Some(ManaCost::Cost {
                shards: vec![ManaCostShard::Blue],
                generic
            }),
        );
    };
    assert_eq!(
        runner.state().objects[&original].chosen_card_name(),
        Some("Consider")
    );
    cost(&runner, consider, 2);
    cost(&runner, opt, 0);

    let events = submit(&mut runner, TROLL);
    let id = pending_spellbook_entry_child(&runner);
    assert_entry_unpublished(&events, id);
    let events = choose_named(&mut runner, &ChoiceType::opponent(), &P1.0.to_string());
    assert_entry_unpublished(&events, id);
    assert_eq!(pending_spellbook_entry_child(&runner), id);
    let mut runner = saved_game_runner(&runner);
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), battlefield_spellbook_database());
    assert_eq!(pending_spellbook_entry_child(&runner), id);
    let events = choose_card_name(&mut runner, "Opt");
    outside_game_entry_receipts(&events, id, Zone::Battlefield);
    let copy = &runner.state().objects[&id];
    assert_eq!(copy.name, PEACEKEEPER);
    assert_eq!(copy.chosen_card_name(), Some("Opt"));
    assert_eq!(
        copy.chosen_attributes,
        [
            ChosenAttribute::Player(P1),
            ChosenAttribute::CardName("Opt".into()),
        ],
    );
    assert!(!copy.is_token);
    assert_eq!(
        runner.state().objects[&original].chosen_card_name(),
        Some("Consider")
    );
    assert!(runner.state().pending_liminal_entry_resume.is_none());
    assert!(runner.state().liminal_entries.is_empty());
    assert!(settled(runner.state()));
    cost(&runner, consider, 2);
    cost(&runner, opt, 2);

    runner.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    let card_id = runner.state().objects[&opt].card_id;
    let error = runner
        .act(GameAction::CastSpell {
            object_id: opt,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect_err("the opponent's lone Island cannot pay the copied tax");
    assert!(
        matches!(error, engine::game::engine::EngineError::ActionNotAllowed(message)
        if message == "Cannot pay mana cost")
    );
    assert_eq!(runner.state().objects[&opt].zone, Zone::Hand);
}

#[test]
fn spellbook_entry_restores_copy_target_choice_before_the_new_copied_choice() {
    let (mut runner, _, original) = garruk_draft(&[], Some(MIRROR_IMAGE));
    let original = original.unwrap();
    let automaton = object_named(runner.state(), AUTOMATON);
    let before = submit(&mut runner, TROLL);
    let WaitingFor::ReplacementChoice { candidates, .. } = &runner.state().waiting_for else {
        panic!(
            "expected Mirror Image's optional entry replacement, got {:?}",
            runner.state().waiting_for
        );
    };
    let entry_ref = runner
        .state()
        .pending_replacement
        .as_ref()
        .unwrap()
        .proposed
        .affected_object_id()
        .unwrap();
    assert_entry_unpublished(&before, entry_ref);
    assert_eq!(candidates[0].source_id, entry_ref);
    let result = runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    assert_entry_unpublished(&result.events, entry_ref);
    assert_eq!(pending_spellbook_entry_child(&runner), entry_ref);
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::CopyTargetChoice {
        player: P0, source_id, valid_targets, purpose: CopyTargetPurpose::BecomeCopy, ..
    } if *source_id == entry_ref && valid_targets.contains(&automaton))
    );
    let mut runner = saved_game_runner(&runner);
    assert_eq!(pending_spellbook_entry_child(&runner), entry_ref);
    let result = runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(automaton)),
        })
        .unwrap();
    assert_entry_unpublished(&result.events, entry_ref);
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::NamedChoice {
        source: Some(source), choice_type: ChoiceType::CreatureType { .. }, ..
    } if source.prompt.identity.reference.object_id == entry_ref)
    );
    assert!(!runner.state().objects.contains_key(&entry_ref));
    let events = choose_named(
        &mut runner,
        &ChoiceType::CreatureType {
            options: Vec::new(),
        },
        "Elf",
    );
    outside_game_entry_receipts(&events, entry_ref, Zone::Battlefield);
    let state = runner.state();
    assert_eq!(state.objects[&entry_ref].name, AUTOMATON);
    assert_eq!(
        state.objects[&entry_ref].chosen_creature_type(),
        Some("Elf")
    );
    assert!(!state.objects[&entry_ref].is_token);
    assert_eq!(
        state.objects[&automaton].chosen_creature_type(),
        Some("Construct")
    );
    assert_eq!(state.objects[&original].name, MIRROR_IMAGE);
    assert!(state.pending_liminal_entry_resume.is_none());
    assert!(state.liminal_entries.is_empty());
    assert!(settled(state));
    assert_reflection_spent(&mut runner);

    let (mut control, _, _) = garruk_draft(&[], None);
    let events = submit(&mut control, TROLL);
    let troll = object_named(control.state(), TROLL);
    outside_game_entry_receipts(&events, troll, Zone::Battlefield);
    assert!(settled(control.state()));
}

#[test]
fn spellbook_counter_ordering_finishes_after_restore_before_the_entry_receipt() {
    for double_first in [false, true] {
        let (mut runner, _, _) = garruk_draft(
            &["Hardened Scales", "Doubling Season", "Elemental Bond"],
            None,
        );
        let bond = object_named(runner.state(), "Elemental Bond");
        let events = submit(&mut runner, TROLL);
        assert!(!events
            .iter()
            .any(|event| matches!(event, GameEvent::ObjectConjured { .. })));
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P0, .. }
        ));
        let mut runner = saved_game_runner(&runner);
        let id = object_named(runner.state(), TROLL);
        let first = object_named(
            runner.state(),
            if double_first {
                "Doubling Season"
            } else {
                "Hardened Scales"
            },
        );
        let pending = runner.state().pending_replacement.as_ref().unwrap();
        assert_eq!(pending.proposed.affected_object_id(), Some(id));
        let index = pending
            .candidates
            .iter()
            .position(|candidate| candidate.source == first)
            .unwrap();
        let result = runner.act(GameAction::ChooseReplacement { index }).unwrap();
        outside_game_entry_receipts(&result.events, id, Zone::Battlefield);
        assert!(result.events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, from: None, record, .. }
                if *object_id == id && record.power.read(Reader::Outside) == Some(if double_first { 5 } else { 6 })
        )));
        assert_eq!(
            runner.state().objects[&id]
                .counters(Reader::Outside)
                .get(&CounterType::Plus1Plus1)
                .copied()
                .unwrap_or(0),
            if double_first { 3 } else { 4 },
        );
        assert_eq!(
            runner
                .state()
                .stack
                .iter()
                .filter(|entry| entry.source_id == bond)
                .count(),
            1
        );
        let hand_before = runner.state().players[0].hand.len();
        drive_until(&mut runner, settled);
        assert_eq!(runner.state().players[0].hand.len(), hand_before + 1);
        assert!(settled(runner.state()));
    }
}

#[test]
fn blood_age_muster_random_entry_keeps_the_written_tail_behind_riot() {
    for (rhythm_owner, counter) in [
        (None, false),
        (Some(P1), false),
        (Some(P0), true),
        (Some(P0), false),
    ] {
        let db = battlefield_spellbook_database();
        let mut game = scenario(Phase::PreCombatMain, db);
        let muster = game.add_real_card(P0, "Blood Age Muster", Zone::Battlefield, db);
        let exiled = game.add_real_card(P0, "Island", Zone::Graveyard, db);
        let cling = game.add_real_card(P0, "Cling to Dust", Zone::Hand, db);
        game.add_real_card(P0, "Swamp", Zone::Battlefield, db);
        if let Some(owner) = rhythm_owner {
            game.add_real_card(owner, "Rhythm of the Wild", Zone::Battlefield, db);
        }
        let mut runner = build(game, db);
        let mut observed = runner
            .cast(cling)
            .target_object(exiled)
            .resolve()
            .events()
            .to_vec();
        observed.extend(
            drive_until(&mut runner, |state| {
                matches!(state.waiting_for, WaitingFor::ReplacementChoice { .. }) || settled(state)
            })
            .events,
        );
        assert_eq!(runner.state().objects[&exiled].zone, Zone::Exile);
        let events = if rhythm_owner == Some(P0) {
            let WaitingFor::ReplacementChoice {
                player: P0,
                candidates,
                ..
            } = &runner.state().waiting_for
            else {
                panic!(
                    "expected the drafted creature's riot prompt, got {:?}",
                    runner.state().waiting_for
                );
            };
            assert_eq!(candidates.len(), 2);
            assert!(runner.state().pending_replacement.is_some());
            assert!(runner.state().active_ability_continuation().is_some());
            assert!(!observed.iter().any(|event| matches!(
                event, GameEvent::EffectResolved { source_id, kind: EffectKind::ApplyPerpetual, .. } if *source_id == muster
            )));
            let index = candidates
                .iter()
                .position(|candidate| {
                    if counter {
                        candidate.description.contains("+1/+1")
                    } else {
                        candidate.description == "It gains haste"
                    }
                })
                .unwrap();
            runner
                .act(GameAction::ChooseReplacement { index })
                .unwrap()
                .events
        } else {
            observed
        };
        let id = *runner
            .state()
            .last_created_token_ids
            .first()
            .expect("the draft completed");
        outside_game_entry_receipts(&events, id, Zone::Battlefield);
        if rhythm_owner == Some(P0) {
            assert_eq!(
                runner.state().objects[&id]
                    .counters(Reader::Outside)
                    .get(&CounterType::Plus1Plus1)
                    .copied()
                    .unwrap_or(0),
                u32::from(counter),
            );
        }
        let card = &runner.state().objects[&id];
        let printed_haste = db
            .get_face_by_name(&card.name)
            .unwrap()
            .keywords
            .contains(&engine::types::keywords::Keyword::Haste);
        assert_eq!(
            card.has_keyword(&engine::types::keywords::Keyword::Haste),
            printed_haste || (rhythm_owner == Some(P0) && !counter),
        );
        assert!(runner.state().pending_liminal_entry_resume.is_none());
        assert!(runner.state().liminal_entries.is_empty());
        assert!(runner.state().active_ability_continuation().is_none());
        assert!(settled(runner.state()));
    }
}

/// Builds the scenario and rehydrates it from the card database, which seeds
/// the outside-the-game registry the drafted cards are conjured from.
fn build(scenario: GameScenario, db: &CardDatabase) -> GameRunner {
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    runner
}

fn names(book: &[&str]) -> Vec<String> {
    book.iter().map(|name| name.to_string()).collect()
}

/// Reach-guard: the real data pipeline put the printed spellbook on the source's instructions.
fn assert_real_spellbook(runner: &GameRunner, source: ObjectId, book: &[&str]) {
    let object = &runner.state().objects[&source];
    let mut books = Vec::new();
    let mut collect = |effect: &Effect| {
        if let Effect::DraftFromSpellbook { book, .. } = effect {
            books.push(book.as_deref().cloned());
        }
        ControlFlow::<()>::Continue(())
    };
    for ability in object.base_abilities.iter() {
        let _ = visit_ability_def(ability, &mut collect);
    }
    for trigger in object.base_trigger_definitions.iter() {
        let _ = visit_trigger(trigger, &mut collect);
    }
    assert!(!books.is_empty() && books.iter().all(|found| *found == Some(names(book))));
}

/// The list of each spellbook instruction in the abilities and triggers `source` has now.
fn draft_lists(state: &GameState, source: ObjectId) -> Vec<Option<Vec<String>>> {
    let object = &state.objects[&source];
    let mut lists = Vec::new();
    let mut collect = |effect: &Effect| {
        if let Effect::DraftFromSpellbook { book, .. } = effect {
            lists.push(book.as_deref().cloned());
        }
        ControlFlow::<()>::Continue(())
    };
    for ability in object.abilities.iter() {
        let _ = visit_ability_def(ability, &mut collect);
    }
    for entry in object.trigger_definitions.iter_all() {
        let _ = visit_trigger(entry.definition(), &mut collect);
    }
    lists
}

/// What a drive saw on the way to its stop condition.
#[derive(Default)]
struct DriveLog {
    events: Vec<GameEvent>,
    order_prompts: usize,
}

/// Drives the game through priority passes, trigger ordering (identity order,
/// through `GameAction::OrderTriggers`) and empty attack declarations until
/// `stop` holds. Any other prompt is a test-harness failure.
fn drive_until(runner: &mut GameRunner, mut stop: impl FnMut(&GameState) -> bool) -> DriveLog {
    let mut log = DriveLog::default();
    for _ in 0..DRIVE_CAP {
        if stop(runner.state()) {
            return log;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::OrderTriggers { triggers, .. } => {
                log.order_prompts += 1;
                GameAction::OrderTriggers {
                    order: (0..triggers.len()).collect(),
                }
            }
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            other => panic!("drive_until: unexpected prompt {other:?}"),
        };
        let result = runner
            .act(action)
            .expect("the drive's action must be accepted");
        log.events.extend(result.events);
    }
    panic!(
        "drive_until: the stop condition never held; waiting for {:?}",
        runner.state().waiting_for
    );
}

fn at_draft(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::SpellbookDraft { .. })
}

fn settled(state: &GameState) -> bool {
    matches!(state.waiting_for, WaitingFor::Priority { .. }) && state.stack.is_empty()
}

/// The pending draft's `(player, source, options)`.
fn pending_draft(state: &GameState) -> (PlayerId, ObjectId, Vec<String>) {
    match &state.waiting_for {
        WaitingFor::SpellbookDraft {
            player,
            source_id,
            options,
            ..
        } => (*player, *source_id, options.clone()),
        other => panic!("expected a spellbook draft, got {other:?}"),
    }
}

/// Asserts `options` is a three-card draft offer of distinct members of `book`.
fn assert_three_card_offer(options: &[String], book: &[&str]) {
    assert_eq!(options.len(), 3, "a draft shows three cards: {options:?}");
    let distinct: HashSet<&str> = options.iter().map(String::as_str).collect();
    assert_eq!(
        distinct.len(),
        3,
        "the offered cards are distinct: {options:?}"
    );
    assert!(
        distinct.iter().all(|name| book.contains(name)),
        "every offered card is a member of the source's spellbook: {options:?}"
    );
}

/// CR 603.3: the specified permanent's draft trigger is pending, not resolving.
fn assert_only_draft_trigger(state: &GameState, source: ObjectId) {
    assert_eq!(state.stack.len(), 1);
    assert_top_draft_trigger(state, source);
}

fn assert_top_draft_trigger(state: &GameState, source: ObjectId) {
    assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
    let trigger = state.stack.back().unwrap();
    assert_eq!((trigger.controller, trigger.source_id), (P0, source));
    assert!(matches!(
        trigger.kind,
        StackEntryKind::TriggeredAbility { .. }
    ));
    assert!(matches!(
        trigger.ability().map(|ability| &ability.effect),
        Some(Effect::DraftFromSpellbook { .. })
    ));
}

fn submit(runner: &mut GameRunner, card: &str) -> Vec<GameEvent> {
    runner
        .act(GameAction::SubmitSpellbookDraft {
            card: card.to_string(),
        })
        .expect("an offered card must be accepted")
        .events
}

/// The single object named `name`.
fn object_named(state: &GameState, name: &str) -> ObjectId {
    let ids: Vec<ObjectId> = state
        .objects
        .values()
        .filter(|object| object.name == name)
        .map(|object| object.id)
        .collect();
    assert_eq!(ids.len(), 1, "exactly one object named {name}: {ids:?}");
    ids[0]
}

/// The `PlayFromExile` permissions on `object`.
fn exile_grants(state: &GameState, object: ObjectId) -> Vec<&CastingPermission> {
    state.objects[&object]
        .casting_permissions
        .iter()
        .filter(|permission| matches!(permission, CastingPermission::PlayFromExile { .. }))
        .collect()
}

/// Asserts `object` holds exactly one until-end-of-turn exile grant with
/// `mode`, stamped with `source`.
fn assert_single_grant(state: &GameState, object: ObjectId, mode: CardPlayMode, source: ObjectId) {
    let grants = exile_grants(state, object);
    assert_eq!(grants.len(), 1, "exactly one exile grant: {grants:?}");
    match grants[0] {
        CastingPermission::PlayFromExile {
            duration,
            mode: granted,
            source_id,
            ..
        } => {
            // CR 611.2a + CR 514.2: an "until end of turn" effect lasts as stated and ends in the cleanup step.
            assert_eq!(*duration, Duration::UntilEndOfTurn);
            assert_eq!(*granted, mode);
            assert_eq!(*source_id, Some(source), "the grant names its own source");
        }
        other => panic!("expected PlayFromExile, got {other:?}"),
    }
}

/// Asserts `events` move `object` from hand to exile.
fn assert_exiled_from_hand(events: &[GameEvent], object: ObjectId) {
    assert!(
        events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged {
                object_id,
                from: Some(Zone::Hand),
                to: Zone::Exile,
                ..
            } if *object_id == object
        )),
        "CR 608.2c + CR 701.13a: the drafted card goes to hand, then is exiled from there"
    );
}

/// Arms Scavenger (plus `extra` permanents) on P0's battlefield at untap,
/// driven to its upkeep draft (CR 503.1a). Returns the runner and Arms's id.
fn arms_upkeep_draft(db: &CardDatabase, extra: &[&str]) -> (GameRunner, ObjectId) {
    let mut scenario = scenario(Phase::Untap, db);
    let arms = scenario.add_real_card(P0, "Arms Scavenger", Zone::Battlefield, db);
    for name in extra {
        scenario.add_real_card(P0, name, Zone::Battlefield, db);
    }
    let mut runner = build(scenario, db);
    assert_real_spellbook(&runner, arms, &ARMS_SCAVENGER_SPELLBOOK);
    runner.advance_to_upkeep();
    drive_until(&mut runner, at_draft);
    (runner, arms)
}

/// R1: Arms Scavenger's draft offers three distinct members of its real
/// 15-card spellbook, and a real member outside the offer is not a legal pick.
#[test]
fn arms_scavenger_draft_offers_three_distinct_members_of_its_spellbook() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let (mut runner, arms) = arms_upkeep_draft(db, &[]);
    let (player, source, options) = pending_draft(runner.state());
    assert_eq!(player, P0);
    assert_eq!(source, arms);
    assert_three_card_offer(&options, &ARMS_SCAVENGER_SPELLBOOK);

    // A member of the book that was not offered is rejected, and the offer is
    // neither resampled nor dropped.
    let outside = ARMS_SCAVENGER_SPELLBOOK
        .iter()
        .find(|name| !options.iter().any(|offered| offered == *name))
        .expect("a 15-card book has members outside a 3-card offer");
    assert!(
        runner
            .act(GameAction::SubmitSpellbookDraft {
                card: outside.to_string(),
            })
            .is_err(),
        "{outside} was not offered, so it cannot be drafted"
    );
    assert_eq!(pending_draft(runner.state()).2, options, "the offer stands");
    assert!(
        runner.state().objects.values().all(|o| o.name != *outside),
        "the rejected card was not created"
    );

    // Reach: an offered card is accepted.
    submit(&mut runner, &options[0]);
    object_named(runner.state(), &options[0]);
}

/// R2: Follow the Tracks ("a card of your choice") keeps the whole-book choice.
#[test]
fn follow_the_tracks_offers_its_whole_spellbook() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut scenario = scenario(Phase::PreCombatMain, db);
    let spell = scenario.add_real_card(P0, "Follow the Tracks", Zone::Hand, db);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let mut runner = build(scenario, db);
    assert_real_spellbook(&runner, spell, &FOLLOW_THE_TRACKS_SPELLBOOK);

    let outcome = runner.cast(spell).resolve();
    let options = match outcome.final_waiting_for() {
        WaitingFor::SpellbookDraft { options, .. } => options.clone(),
        other => panic!("expected the spellbook choice, got {other:?}"),
    };
    let offered: HashSet<&str> = options.iter().map(String::as_str).collect();
    assert_eq!(
        offered,
        HashSet::from(FOLLOW_THE_TRACKS_SPELLBOOK),
        "\"a card of your choice\" offers the whole spellbook"
    );

    submit(&mut runner, &options[0]);
    let gate = object_named(runner.state(), &options[0]);
    assert_eq!(runner.state().objects[&gate].zone, Zone::Battlefield);
    assert!(settled(runner.state()), "{:?}", runner.state().waiting_for);
}

/// R3: Goblin Influx Array ("a random card") conjures one book entry into hand
/// with no prompt.
#[test]
fn goblin_influx_array_conjures_a_random_book_entry_without_a_prompt() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut scenario = scenario(Phase::PreCombatMain, db);
    let array = scenario.add_real_card(P0, "Goblin Influx Array", Zone::Battlefield, db);
    let mut runner = build(scenario, db);
    assert_real_spellbook(&runner, array, &GOBLIN_INFLUX_ARRAY_SPELLBOOK);

    drive_until(&mut runner, |state| state.phase == Phase::End);
    let hand_before: HashSet<ObjectId> = runner.state().players[0].hand.iter().copied().collect();
    drive_until(&mut runner, |state| {
        assert!(!at_draft(state), "a random conjure never prompts");
        settled(state)
    });
    let state = runner.state();
    let new_cards: Vec<&str> = state.players[0]
        .hand
        .iter()
        .filter(|id| !hand_before.contains(id))
        .map(|id| state.objects[id].name.as_str())
        .collect();
    assert_eq!(new_cards.len(), 1, "one card is conjured: {new_cards:?}");
    assert!(
        GOBLIN_INFLUX_ARRAY_SPELLBOOK.contains(&new_cards[0]),
        "the conjured card is a member of the spellbook: {new_cards:?}"
    );
}

/// R4: the AI's legal picks are exactly the offer.
#[test]
fn ai_legal_draft_picks_are_exactly_the_offer() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let (runner, _) = arms_upkeep_draft(db, &[]);
    let (_, _, options) = pending_draft(runner.state());
    let picks: HashSet<String> = engine::ai_support::legal_actions(runner.state())
        .into_iter()
        .filter_map(|action| match action {
            GameAction::SubmitSpellbookDraft { card } => Some(card),
            _ => None,
        })
        .collect();
    assert_eq!(picks, options.iter().cloned().collect::<HashSet<_>>());
    assert!(
        ARMS_SCAVENGER_SPELLBOOK
            .iter()
            .filter(|name| !options.iter().any(|offered| offered == *name))
            .all(|name| !picks.contains(*name)),
        "the twelve unoffered members are not legal picks"
    );
}

/// R5: the offer is private to the drafting player.
#[test]
fn the_draft_offer_is_hidden_from_other_viewers() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let (runner, _) = arms_upkeep_draft(db, &[]);
    let (_, _, options) = pending_draft(runner.state());
    assert_eq!(
        pending_draft(&filter_state_for_viewer(runner.state(), P0)).2,
        options,
        "the drafting player sees the offer"
    );
    let (player, _, hidden) = pending_draft(&filter_state_for_viewer(runner.state(), P1));
    assert_eq!(player, P0, "the opponent still sees who is drafting");
    assert!(
        hidden.is_empty(),
        "the opponent does not see the offer: {hidden:?}"
    );
}

#[test]
fn face_down_spellbook_sources_hide_their_books_and_do_not_pass_them_to_a_copy() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    let arms = game.add_real_card(P0, "Arms Scavenger", Zone::Battlefield, db);
    let mirror = game.add_real_card(P0, MIRROR_IMAGE, Zone::Hand, db);
    let first = game.add_real_card(P0, "Cyber Conversion", Zone::Hand, db);
    let second = game.add_real_card(P0, "Cyber Conversion", Zone::Hand, db);
    let quasiduplicate = game.add_real_card(P0, "Quasiduplicate", Zone::Hand, db);
    for _ in 0..10 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    assert_real_spellbook(&runner, arms, &ARMS_SCAVENGER_SPELLBOOK);
    runner
        .cast(mirror)
        .replacement_choice(0)
        .copy_target(arms)
        .resolve()
        .assert_zone(&[mirror], Zone::Battlefield);
    let copy = &runner.state().objects[&mirror];
    assert_eq!(copy.name, "Arms Scavenger");
    assert_eq!(copy.base_name, MIRROR_IMAGE);
    assert_eq!(
        draft_lists(runner.state(), mirror),
        [Some(names(&ARMS_SCAVENGER_SPELLBOOK))]
    );

    // CR 708.2 + CR 708.5: neither the printed nor the copied book should
    // identify the face under a face-down permanent to another player.
    runner.cast(first).target_object(arms).resolve();
    runner.cast(second).target_object(mirror).resolve();
    assert!(settled(runner.state()));
    assert_eq!(
        runner.state().objects[&arms].spellbook,
        names(&ARMS_SCAVENGER_SPELLBOOK)
    );
    let opponent = filter_state_for_viewer(runner.state(), P1);
    for id in [arms, mirror] {
        assert!(runner.state().objects[&id].face_down);
        let hidden = &opponent.objects[&id];
        assert!(hidden.face_down);
        assert!(hidden.spellbook.is_empty());
    }

    // CR 707.2 + CR 708.2: copy the visible Cyberman characteristics,
    // not the book or upkeep trigger on the printed face underneath them.
    runner.cast(quasiduplicate).target_object(arms).resolve();
    assert!(settled(runner.state()));
    let [token] = runner.state().last_created_token_ids.as_slice() else {
        panic!("Quasiduplicate must have created one token");
    };
    let token = &runner.state().objects[token];
    assert_eq!(token.zone, Zone::Battlefield);
    assert!(token.is_token && !token.face_down);
    assert!(token
        .card_types
        .subtypes
        .iter()
        .any(|name| name == "Cyberman"));
    assert!(token.trigger_definitions.is_empty());
    assert!(token.spellbook.is_empty());

    // CR 113.7a + CR 708.5: a trigger that waits on the stack when its source is turned face down
    // shows the opponent no list.
    let mut game = scenario(Phase::Untap, db);
    let arms = game.add_real_card(P0, "Arms Scavenger", Zone::Battlefield, db);
    let conversion = game.add_real_card(P0, "Cyber Conversion", Zone::Hand, db);
    for _ in 0..3 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    // The permanents came in on an earlier turn.
    runner.state_mut().zone_changes_this_turn.clear();
    runner.advance_to_upkeep();
    assert_only_draft_trigger(runner.state(), arms);
    runner.cast(conversion).target_object(arms).commit();
    runner.pass_both_players();
    assert!(runner.state().objects[&arms].face_down);
    let waiting_list = |state: &GameState| match state.stack.back().unwrap().ability() {
        Some(ability) => match &ability.effect {
            Effect::DraftFromSpellbook { book, .. } => book.as_deref().cloned(),
            other => panic!("expected the draft trigger, got {other:?}"),
        },
        None => panic!("expected the waiting trigger"),
    };
    assert_eq!(
        waiting_list(runner.state()),
        Some(names(&ARMS_SCAVENGER_SPELLBOOK))
    );
    assert_eq!(
        waiting_list(&filter_state_for_viewer(runner.state(), P1)),
        None,
        "the opponent sees no list on the waiting trigger"
    );
}

const KEY: &str = "Key to the Archive";
const STEEL: &str = "Sculpting Steel";

/// The granted trigger of an older save has no list. Its saved source is Predatory Sliver, which
/// does not print the trigger, so it conjures nothing, as before.
#[test]
fn weftwinders_waiting_trigger_conjures_a_sliver_after_its_source_becomes_key() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let key_book = &db.get_face_by_name(KEY).unwrap().metadata.spellbook;
    assert_eq!(key_book.len(), 15);
    let slivers = slivers_spellbook(db);
    let mut game = scenario(Phase::PreCombatMain, db);
    game.add_real_card(P0, "Sliver Weftwinder", Zone::Battlefield, db);
    let sliver = game.add_real_card(P0, "Predatory Sliver", Zone::Hand, db);
    let key = game.add_real_card(P1, KEY, Zone::Battlefield, db);
    let polymorph = game.add_real_card(P0, "True Polymorph", Zone::Hand, db);
    for _ in 0..6 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    for _ in 0..2 {
        game.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let mut runner = build(game, db);

    runner
        .cast(sliver)
        .alternative_cast(AlternativeCastDecision::Normal)
        .commit();
    runner.pass_both_players();
    // CR 603.3: Weftwinder's granted ETB is on the stack with Predatory Sliver
    // as its source, not the permanent that granted it.
    assert_only_draft_trigger(runner.state(), sliver);

    runner
        .cast(polymorph)
        .target_objects(&[sliver, key])
        .commit();
    runner.pass_both_players();
    // CR 707.2 + CR 113.7a: the source is now a copy of Key, but the
    // trigger already on the stack still belongs to the original ability.
    let copy = &runner.state().objects[&sliver];
    assert_eq!(copy.name, KEY);
    assert_eq!(
        draft_lists(runner.state(), sliver),
        [Some(key_book.clone())]
    );
    assert_only_draft_trigger(runner.state(), sliver);

    let current =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let mut legacy = current.clone();
    strip_new_spellbook_keys(&mut legacy);
    for (mut restored, conjures) in [
        (restore_spellbook_game(current, db), 1),
        (restore_spellbook_game(legacy, db), 0),
    ] {
        let log = drive_until(&mut restored, settled);
        let conjured = conjured_names(&log.events);
        assert_eq!(conjured.len(), conjures);
        assert!(conjured.iter().all(|name| slivers.contains(name)));
        // CR 608.2c + CR 121.1: the draw happens either way.
        assert_eq!(
            log.events
                .iter()
                .filter(|event| matches!(event, GameEvent::CardDrawn { player_id: P0, .. }))
                .count(),
            1
        );
    }
}

fn slivers_spellbook(db: &CardDatabase) -> &[String] {
    let slivers = &db
        .get_face_by_name("Sliver Weftwinder")
        .unwrap()
        .metadata
        .spellbook;
    assert_eq!(slivers.len(), 24);
    slivers
}

/// Maskwood Nexus makes the token copy of Arms Scavenger a Sliver, so it enters with Sliver
/// Weftwinder's trigger and with Arms Scavenger's. Each uses the list of the card it is printed
/// on: every card from Weftwinder's trigger is a Sliver, and the token's own upkeep trigger
/// offers only cards of Arms Scavenger.
#[test]
fn an_arms_scavenger_token_conjures_a_sliver_and_drafts_from_its_own_book() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    game.add_real_card(P0, "Sliver Weftwinder", Zone::Battlefield, db);
    game.add_real_card(P0, "Maskwood Nexus", Zone::Battlefield, db);
    let arms = game.add_real_card(P0, "Arms Scavenger", Zone::Battlefield, db);
    for _ in 0..3 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let quasiduplicate = game.add_real_card(P0, "Quasiduplicate", Zone::Hand, db);
    let mut runner = build(game, db);
    // Maskwood Nexus grants the types of this list; a real game fills it when decks load.
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();

    runner.cast(quasiduplicate).target_object(arms).commit();
    runner.pass_both_players();
    let [token] = runner.state().last_created_token_ids[..] else {
        panic!("Quasiduplicate creates one token");
    };
    // CR 603.6a: the granted trigger sees the token that has it enter.
    assert_only_draft_trigger(runner.state(), token);
    let copy = &runner.state().objects[&token];
    assert_eq!(copy.name, "Arms Scavenger");
    assert_real_spellbook(&runner, token, &ARMS_SCAVENGER_SPELLBOOK);

    let save = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored = restore_spellbook_game(save.clone(), db);
    let mut legacy_save = save;
    strip_new_spellbook_keys(&mut legacy_save);
    let legacy = restore_spellbook_game(legacy_save, db);
    let slivers = slivers_spellbook(db);
    // An older save does not say which card grants the waiting trigger, so it conjures nothing.
    for (branch, mut runner, conjures) in [
        ("live", runner, 1),
        ("restored", restored, 1),
        ("legacy save", legacy, 0),
    ] {
        let turn = runner.state().turn_number;
        let log = drive_until(&mut runner, settled);
        let conjured = conjured_names(&log.events);
        assert_eq!(conjured.len(), conjures, "{branch}");
        assert!(
            conjured.iter().all(|name| slivers.contains(name)),
            "{branch}: {conjured:?}"
        );
        // CR 608.2c + CR 121.1: the rest of the granted trigger still happens.
        assert_eq!(
            log.events
                .iter()
                .filter(|event| matches!(event, GameEvent::CardDrawn { player_id: P0, .. }))
                .count(),
            1,
            "{branch}"
        );

        drive_until(&mut runner, |state| {
            state.active_player == P0
                && state.turn_number > turn
                && state.phase == Phase::Upkeep
                && !settled(state)
        });
        let mut sources = HashSet::new();
        for _ in 0..2 {
            drive_until(&mut runner, at_draft);
            let (player, source, options) = pending_draft(runner.state());
            assert_eq!(player, P0, "{branch}");
            assert_three_card_offer(&options, &ARMS_SCAVENGER_SPELLBOOK);
            submit(&mut runner, &options[0]);
            sources.insert(source);
        }
        assert_eq!(sources, HashSet::from([arms, token]), "{branch}");
    }
}

/// Sliver Weftwinder's trigger conjures a card from the Slivers Spellbook for each Sliver that
/// enters: Weftwinder itself, an Arms Scavenger, which has another spellbook, and a Predatory
/// Sliver, which has none.
#[test]
fn weftwinders_trigger_uses_only_the_slivers_spellbook() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let slivers = slivers_spellbook(db);
    for entrant in ["Sliver Weftwinder", "Arms Scavenger", "Predatory Sliver"] {
        let mut game = scenario(Phase::PreCombatMain, db);
        if entrant != "Sliver Weftwinder" {
            game.add_real_card(P0, "Sliver Weftwinder", Zone::Battlefield, db);
        }
        game.add_real_card(P0, "Maskwood Nexus", Zone::Battlefield, db);
        let id = game.add_real_card(P0, entrant, Zone::Hand, db);
        let mana = [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ]
        .into_iter()
        .chain(std::iter::repeat_n(ManaType::Colorless, 6))
        .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect();
        game.with_mana_pool(P0, mana);
        let mut runner = build(game, db);
        runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();

        runner
            .cast(id)
            .alternative_cast(AlternativeCastDecision::Normal)
            .commit();
        runner.pass_both_players();
        assert_only_draft_trigger(runner.state(), id);
        let conjured = conjured_until_settled(&mut runner);
        assert_eq!(conjured.len(), 1, "{entrant}");
        assert!(slivers.contains(&conjured[0]), "{entrant}: {conjured:?}");
    }
}

/// CR 707.2: Grizzly Bears enters as a copy of Predatory Sliver. Neither has a spellbook, and it
/// still conjures a Sliver with the trigger that Sliver Weftwinder grants.
#[test]
fn a_creature_entering_as_predatory_sliver_conjures_from_the_slivers_spellbook() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let slivers = slivers_spellbook(db);
    let mut game = scenario(Phase::PreCombatMain, db);
    game.add_real_card(P0, "Sliver Weftwinder", Zone::Battlefield, db);
    let predatory = game.add_real_card(P0, "Predatory Sliver", Zone::Battlefield, db);
    let entrant = game.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let reflection = game.add_real_card(P0, "Mystic Reflection", Zone::Hand, db);
    for land in [
        "Island", "Island", "Plains", "Island", "Swamp", "Mountain", "Forest",
    ] {
        game.add_real_card(P0, land, Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    runner.cast(reflection).target_object(predatory).resolve();
    runner.cast(entrant).commit();
    runner.pass_both_players();
    assert_eq!(runner.state().objects[&entrant].name, "Predatory Sliver");
    assert!(runner.state().objects[&entrant].spellbook.is_empty());
    assert_only_draft_trigger(runner.state(), entrant);
    let conjured = conjured_until_settled(&mut runner);
    assert_eq!(conjured.len(), 1);
    assert!(slivers.contains(&conjured[0]));
}

/// The names conjured while the stack resolves.
fn conjured_until_settled(runner: &mut GameRunner) -> Vec<String> {
    conjured_names(&drive_until(runner, settled).events)
}

fn conjured_names(events: &[GameEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            GameEvent::ObjectConjured { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// CR 707.2: Clone as Sliver Weftwinder has its ability and its book, so its own trigger conjures
/// from the Slivers Spellbook, before and after a load. CR 113.7a: also when Clone has left
/// before the trigger resolves. P1 controls the original, whose ability gives Clone nothing.
#[test]
fn a_clone_of_weftwinder_conjures_from_the_slivers_spellbook() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let slivers = slivers_spellbook(db);
    for returned in [false, true] {
        let mut game = scenario(Phase::PreCombatMain, db);
        let weftwinder = game.add_real_card(P1, "Sliver Weftwinder", Zone::Battlefield, db);
        let clone = game.add_real_card(P0, "Clone", Zone::Hand, db);
        let unsummon = game.add_real_card(P0, "Unsummon", Zone::Hand, db);
        for _ in 0..5 {
            game.add_real_card(P0, "Island", Zone::Battlefield, db);
        }
        let mut runner = build(game, db);
        runner.cast(clone).commit();
        runner.pass_both_players();
        choose_copy(&mut runner, clone, weftwinder);
        let copy = &runner.state().objects[&clone];
        assert_eq!(copy.name, "Sliver Weftwinder");
        assert!(copy.spellbook.is_empty());
        assert_only_draft_trigger(runner.state(), clone);
        if returned {
            runner.cast(unsummon).target_object(clone).commit();
            runner.pass_both_players();
            assert_eq!(runner.state().objects[&clone].zone, Zone::Hand);
            assert_eq!(runner.state().objects[&clone].name, "Clone");
            assert_only_draft_trigger(runner.state(), clone);
        }

        let save =
            serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
        let restored = restore_spellbook_game(save.clone(), db);
        let mut legacy_save = save;
        strip_new_spellbook_keys(&mut legacy_save);
        let legacy = restore_spellbook_game(legacy_save, db);
        for (branch, mut runner) in [("live", runner), ("restored", restored), ("legacy", legacy)] {
            let conjured = conjured_until_settled(&mut runner);
            assert_eq!(conjured.len(), 1, "{branch}, returned: {returned}");
            assert!(slivers.contains(&conjured[0]), "{branch}");
        }
    }
}

/// CR 603.6a + CR 113.7a: Flash puts Predatory Sliver onto the battlefield and sacrifices it in the
/// same resolution. The enters trigger that Sliver Weftwinder grants it is put on the stack after it
/// left and still conjures from the Slivers Spellbook, although Predatory Sliver has no spellbook.
#[test]
fn a_sliver_sacrificed_to_flash_conjures_from_the_slivers_spellbook() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let slivers = slivers_spellbook(db);
    let mut game = scenario(Phase::PreCombatMain, db);
    game.add_real_card(P0, "Sliver Weftwinder", Zone::Battlefield, db);
    let sliver = game.add_real_card(P0, "Predatory Sliver", Zone::Hand, db);
    let flash = game.add_real_card(P0, "Flash", Zone::Hand, db);
    for _ in 0..2 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    runner.cast(flash).commit();
    let mut events = Vec::new();
    for _ in 0..DRIVE_CAP {
        if settled(runner.state()) {
            break;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::OptionalEffectChoice { .. } => {
                GameAction::DecideOptionalEffect { accept: true }
            }
            WaitingFor::EffectZoneChoice { .. } => GameAction::SelectCards {
                cards: vec![sliver],
            },
            WaitingFor::UnlessPayment { .. } => GameAction::PayUnlessCost { pay: false },
            other => panic!("unexpected prompt {other:?}"),
        };
        events.extend(runner.act(action).unwrap().events);
    }
    assert!(settled(runner.state()));
    assert_eq!(runner.state().objects[&sliver].zone, Zone::Graveyard);
    assert!(runner.state().objects[&sliver].spellbook.is_empty());
    let conjured = conjured_names(&events);
    assert_eq!(conjured.len(), 1);
    assert!(slivers.contains(&conjured[0]));
}

/// CR 113.7a: Weftwinder's trigger of an Arms Scavenger token still conjures a Sliver if the token
/// becomes a copy of Weftwinder before the trigger resolves.
#[test]
fn a_waiting_granted_trigger_conjures_a_sliver_after_its_source_becomes_weftwinder() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    let weftwinder = game.add_real_card(P0, "Sliver Weftwinder", Zone::Battlefield, db);
    game.add_real_card(P0, "Maskwood Nexus", Zone::Battlefield, db);
    let arms = game.add_real_card(P0, "Arms Scavenger", Zone::Battlefield, db);
    for _ in 0..9 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let quasiduplicate = game.add_real_card(P0, "Quasiduplicate", Zone::Hand, db);
    let polymorph = game.add_real_card(P0, "True Polymorph", Zone::Hand, db);
    let mut runner = build(game, db);
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    runner.cast(quasiduplicate).target_object(arms).commit();
    runner.pass_both_players();
    let [token] = runner.state().last_created_token_ids[..] else {
        panic!("Quasiduplicate creates one token");
    };
    assert_only_draft_trigger(runner.state(), token);

    runner
        .cast(polymorph)
        .target_objects(&[token, weftwinder])
        .commit();
    runner.pass_both_players();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ChooseLegend { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseLegend { keep: token })
        .unwrap();
    assert_eq!(runner.state().objects[&token].name, "Sliver Weftwinder");
    assert_only_draft_trigger(runner.state(), token);

    let save = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored = restore_spellbook_game(save, db);
    for (branch, mut runner) in [("live", runner), ("restored", restored)] {
        let conjured = conjured_until_settled(&mut runner);
        assert_eq!(conjured.len(), 1, "{branch}");
        assert!(
            slivers_spellbook(db).contains(&conjured[0]),
            "{branch}: {conjured:?}"
        );
    }
}

const GOOSE: &str = "Gilded Goose";
const LAZAV: &str = "Lazav, the Multifarious";

fn oyaminartok_drafts_after_true_polymorph(copier: Option<&str>, final_form: &str) {
    const BEAR: &str = "Oyaminartok, Polar Werebear";
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let book: Vec<&str> = db
        .get_face_by_name(BEAR)
        .unwrap()
        .metadata
        .spellbook
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(book.len(), 15);

    let mut game = scenario(Phase::PreCombatMain, db);
    // Lazav copies a creature card in his controller's graveyard; Clone, a permanent.
    let (bear_player, bear_zone, copier_zone) = match copier {
        None => (P0, Zone::Battlefield, Zone::Hand),
        Some(LAZAV) => (P0, Zone::Graveyard, Zone::Battlefield),
        Some(_) => (P1, Zone::Battlefield, Zone::Hand),
    };
    let bear = game.add_real_card(bear_player, BEAR, bear_zone, db);
    let copier_id = copier.map(|name| game.add_real_card(P0, name, copier_zone, db));
    // Lazav copies Arms Scavenger, which has another list, before Oyaminartok.
    let scavenger = (copier == Some(LAZAV))
        .then(|| game.add_real_card(P0, "Arms Scavenger", Zone::Graveyard, db));
    let goose = game.add_real_card(P0, GOOSE, Zone::Hand, db);
    let donor = if final_form == GOOSE {
        goose
    } else {
        game.add_real_card(P1, final_form, Zone::Battlefield, db)
    };
    let polymorph = game.add_real_card(P0, "True Polymorph", Zone::Hand, db);
    // Goose ({G}), activation ({U}), Polymorph ({4}{U}{U}), optional Clone
    // ({3}{U}) or Lazav ({X}, X = MV). Generic payments cannot spend a color needed later.
    let clone_cost = usize::from(copier.is_some_and(|name| name != LAZAV));
    let mana = std::iter::once(ManaType::Green)
        .chain(std::iter::repeat_n(ManaType::Blue, 3 + clone_cost))
        .chain(std::iter::repeat_n(ManaType::Colorless, 4 + 3 * clone_cost))
        .map(|kind| ManaUnit::new(kind, ObjectId(0), false, vec![]))
        .collect();
    game.with_mana_pool(P0, mana);
    let mut runner = build(game, db);
    assert_real_spellbook(&runner, bear, &book);
    let source = if copier == Some(LAZAV) {
        let lazav = copier_id.unwrap();
        for copied in [scavenger.unwrap(), bear] {
            let x = runner.state().objects[&copied].mana_cost.mana_value();
            for _ in 0..x {
                let mana = ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]);
                runner.state_mut().add_mana_to_pool(P0, mana).unwrap();
            }
            let index = runner.state().objects[&lazav]
                .abilities
                .iter()
                .position(|ability| matches!(ability.effect.as_ref(), Effect::BecomeCopy { .. }))
                .expect("the copy keeps Lazav's ability (CR 707.9a)");
            runner
                .activate(lazav, index)
                .x(x)
                .target_object(copied)
                .resolve();
        }
        let copy = &runner.state().objects[&lazav];
        // CR 707.9b: the copy keeps Lazav's name.
        assert_eq!(copy.name, LAZAV);
        assert_eq!(draft_lists(runner.state(), lazav), [Some(names(&book))]);
        lazav
    } else if let Some(clone) = copier_id {
        runner
            .cast(clone)
            .replacement_choice(0)
            .accept_optional()
            .copy_target(bear)
            .resolve()
            .assert_zone(&[clone], Zone::Battlefield);
        assert_eq!(runner.state().objects[&clone].name, BEAR);
        clone
    } else {
        bear
    };
    runner
        .cast(goose)
        .resolve()
        .assert_zone(&[goose], Zone::Battlefield);
    assert!(settled(runner.state()));
    let food = object_named(runner.state(), "Food");
    assert!(runner.state().objects[&food].is_token);

    let ability_index = runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| matches!(ability.effect.as_ref(), Effect::DraftFromSpellbook { .. }))
        .expect("the source has the draft ability");
    // CR 602.2b + CR 601.2h: pay for the ability with the Food Goose made.
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    let WaitingFor::PayCost {
        player: P0,
        kind: PayCostKind::Sacrifice,
        choices,
        count: 1,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected Oyaminartok's Food sacrifice cost");
    };
    assert_eq!(choices.as_slice(), &[food]);
    // An older save can also hold the activation while its cost is being paid.
    let mut unpaid =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    strip_new_spellbook_keys(&mut unpaid);
    let mut unpaid = restore_spellbook_game(unpaid, db);
    unpaid
        .act(GameAction::SelectCards { cards: vec![food] })
        .unwrap();
    if matches!(
        unpaid.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ) {
        unpaid.act(GameAction::PassPriority).unwrap();
    }
    unpaid.pass_both_players();
    let (_, _, options) = pending_draft(unpaid.state());
    assert_three_card_offer(&options, &book);

    let payment = runner
        .act(GameAction::SelectCards { cards: vec![food] })
        .unwrap();
    assert!(payment.events.iter().any(|event| matches!(
        event, GameEvent::PermanentSacrificed { player_id: P0, object_id, .. }
            if *object_id == food
    )));
    if matches!(
        runner.state().waiting_for,
        WaitingFor::ManaPayment { player: P0, .. }
    ) {
        runner.act(GameAction::PassPriority).unwrap();
    }
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(runner.state().stack.len(), 1);

    // CR 702.11b: the source's controller can target their own Oyaminartok.
    runner
        .cast(polymorph)
        .target_objects(&[source, donor])
        .commit();
    runner.pass_both_players();
    let save = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let restored = restore_spellbook_game(save.clone(), db);
    let mut legacy_save = save;
    strip_new_spellbook_keys(&mut legacy_save);
    let legacy = restore_spellbook_game(legacy_save, db);
    for (branch, mut runner) in [
        ("live", runner),
        ("restored", restored),
        ("legacy save", legacy),
    ] {
        let copy = &runner.state().objects[&source];
        assert_eq!(copy.name, final_form, "{branch}");
        // Key brings its own list. The pending activation must not offer it.
        assert_eq!(
            !draft_lists(runner.state(), source).is_empty(),
            final_form == KEY,
            "{branch}"
        );
        // Clone and Lazav have no own printed book to fall back to.
        assert_eq!(!copy.spellbook.is_empty(), copier.is_none(), "{branch}");
        assert_eq!(runner.state().stack.len(), 1, "{branch}");
        let activation = runner.state().stack.back().unwrap();
        assert_eq!((activation.controller, activation.source_id), (P0, source));
        assert!(matches!(
            activation.kind,
            StackEntryKind::ActivatedAbility { .. }
        ));
        assert!(matches!(
            activation.ability().map(|ability| &ability.effect),
            Some(Effect::DraftFromSpellbook { .. })
        ));

        runner.pass_both_players();
        let (player, draft_source, options) = pending_draft(runner.state());
        assert_eq!((player, draft_source), (P0, source), "{branch}");
        assert_three_card_offer(&options, &book);
        submit(&mut runner, &options[0]);
        let drafted = object_named(runner.state(), &options[0]);
        assert_eq!(
            runner.state().objects[&drafted].zone,
            Zone::Hand,
            "{branch}"
        );
        drive_until(&mut runner, settled);
    }
}

#[test]
fn native_oyaminartok_drafts_after_true_polymorph() {
    oyaminartok_drafts_after_true_polymorph(None, GOOSE);
}

#[test]
fn copied_oyaminartok_drafts_after_true_polymorph_and_restore() {
    oyaminartok_drafts_after_true_polymorph(Some("Clone"), GOOSE);
}

#[test]
fn lazav_drafts_from_the_copied_oyaminartoks_spellbook() {
    oyaminartok_drafts_after_true_polymorph(Some(LAZAV), GOOSE);
}

#[test]
fn oyaminartok_keeps_its_own_spellbook_after_becoming_key_to_the_archive() {
    for copier in [None, Some("Clone")] {
        oyaminartok_drafts_after_true_polymorph(copier, KEY);
    }
}

fn unrestricted(kind: ManaType) -> ManaUnit {
    ManaUnit::new(kind, ObjectId(0), false, vec![])
}

/// The type and spend restrictions of each mana in P0's pool.
fn pool_mana(runner: &GameRunner) -> Vec<(ManaType, Vec<ManaRestriction>)> {
    runner.state().players[0]
        .mana_pool
        .units()
        .map(|mana| (mana.color, mana.restrictions))
        .collect()
}

/// What Oyaminartok's {U}{U}{U} looks like when only `phrase` spells may be cast with it.
fn oyaminartok_mana(phrase: &str) -> Vec<(ManaType, Vec<ManaRestriction>)> {
    let restriction = ManaRestriction::OnlyForSpellType(phrase.to_string());
    vec![(ManaType::Blue, vec![restriction]); 3]
}

/// Casts `goose` for its Food, then pays {U} and that Food to draft with Oyaminartok.
fn cast_goose_and_draft_with_oyaminartok(runner: &mut GameRunner, goose: ObjectId, bear: ObjectId) {
    runner
        .cast(goose)
        .resolve()
        .assert_zone(&[goose], Zone::Battlefield);
    let food = object_named(runner.state(), "Food");
    let ability_index = runner.state().objects[&bear]
        .abilities
        .iter()
        .position(|ability| matches!(ability.effect.as_ref(), Effect::DraftFromSpellbook { .. }))
        .expect("Oyaminartok has the draft ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: bear,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    runner
        .act(GameAction::SelectCards { cards: vec![food] })
        .unwrap();
    drive_until(runner, at_draft);
    let (_, _, options) = pending_draft(runner.state());
    submit(runner, &options[0]);
    drive_until(runner, settled);
}

/// The pool cannot pay for `spell`, which three unrestricted `extra` mana make castable.
fn assert_pool_refuses(runner: &mut GameRunner, spell: ObjectId, extra: ManaType) {
    let pool = pool_mana(runner);
    assert!(!can_cast_object_now(runner.state(), P0, spell));
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect_err("the restricted mana cannot pay for this spell");
    assert_eq!(pool_mana(runner), pool);

    let mut funded = runner.state().clone();
    for _ in 0..3 {
        funded.add_mana_to_pool(P0, unrestricted(extra)).unwrap();
    }
    assert!(can_cast_object_now(&funded, P0, spell));
}

/// "Spend this mana only to cast blue creature spells."
#[test]
fn oyaminartok_mana_pays_only_for_blue_creature_spells() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    let bear = game.add_real_card(P0, "Oyaminartok, Polar Werebear", Zone::Battlefield, db);
    let goose = game.add_real_card(P0, GOOSE, Zone::Hand, db);
    let drake = game.add_real_card(P0, "Wind Drake", Zone::Hand, db);
    let myr = game.add_real_card(P0, "Alpha Myr", Zone::Hand, db);
    let divination = game.add_real_card(P0, "Divination", Zone::Hand, db);
    game.with_mana_pool(
        P0,
        [ManaType::Green, ManaType::Blue].map(unrestricted).to_vec(),
    );
    let mut runner = build(game, db);

    cast_goose_and_draft_with_oyaminartok(&mut runner, goose, bear);
    // Reach guard: the "When you do" trigger produced the restricted mana.
    assert_eq!(pool_mana(&runner), oyaminartok_mana("Blue Creature"));

    // A nonblue creature and a blue noncreature are refused.
    assert_pool_refuses(&mut runner, myr, ManaType::Colorless);
    assert_pool_refuses(&mut runner, divination, ManaType::Blue);

    runner
        .cast(drake)
        .resolve()
        .assert_zone(&[drake], Zone::Battlefield);
    assert!(pool_mana(&runner).is_empty());
}

/// CR 612.2: Sleight of Mind changes the color word of "blue creature spells" and leaves the
/// {U} symbols alone.
#[test]
fn sleight_of_mind_makes_oyaminartok_mana_pay_only_for_green_creature_spells() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    let bear = game.add_real_card(P0, "Oyaminartok, Polar Werebear", Zone::Battlefield, db);
    let sleight = game.add_real_card(P0, "Sleight of Mind", Zone::Hand, db);
    let goose = game.add_real_card(P0, GOOSE, Zone::Hand, db);
    let drake = game.add_real_card(P0, "Wind Drake", Zone::Hand, db);
    let grizzly = game.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    game.with_mana_pool(
        P0,
        [ManaType::Blue, ManaType::Green, ManaType::Blue]
            .map(unrestricted)
            .to_vec(),
    );
    let mut runner = build(game, db);

    let outcome = runner.cast(sleight).target_objects(&[bear]).resolve();
    let WaitingFor::NamedChoice {
        choice_type: ChoiceType::Labeled { options },
        ..
    } = outcome.final_waiting_for()
    else {
        panic!("expected Sleight of Mind's color word prompt");
    };
    let change = "Blue -> Green".to_string();
    assert!(options.contains(&change));
    runner
        .act(GameAction::ChooseOption { choice: change })
        .unwrap();
    drive_until(&mut runner, settled);

    cast_goose_and_draft_with_oyaminartok(&mut runner, goose, bear);
    assert_eq!(pool_mana(&runner), oyaminartok_mana("Green Creature"));

    assert_pool_refuses(&mut runner, drake, ManaType::Blue);

    // The {G} of Grizzly Bears needs green mana; only Oyaminartok's mana can pay the {1}.
    let state = runner.state_mut();
    let mut green_only = state.clone();
    green_only.players[0].mana_pool.clear();
    for state in [&mut *state, &mut green_only] {
        state
            .add_mana_to_pool(P0, unrestricted(ManaType::Green))
            .unwrap();
    }
    assert!(!can_cast_object_now(&green_only, P0, grizzly));
    runner
        .cast(grizzly)
        .resolve()
        .assert_zone(&[grizzly], Zone::Battlefield);
    assert_eq!(pool_mana(&runner), oyaminartok_mana("Green Creature")[..2]);
}

/// CR 105.2 + CR 708.2: a two-color spell with blue in it is blue, and a face-down spell has no
/// color although its card is blue.
#[test]
fn oyaminartok_mana_pays_for_a_two_color_spell_but_not_a_face_down_one() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    let bear = game.add_real_card(P0, "Oyaminartok, Polar Werebear", Zone::Battlefield, db);
    let goose = game.add_real_card(P0, GOOSE, Zone::Hand, db);
    let willbender = game.add_real_card(P0, "Willbender", Zone::Hand, db);
    let oracle = game.add_real_card(P0, "Coiling Oracle", Zone::Hand, db);
    game.with_mana_pool(
        P0,
        [ManaType::Green, ManaType::Blue, ManaType::Green]
            .map(unrestricted)
            .to_vec(),
    );
    let mut runner = build(game, db);

    cast_goose_and_draft_with_oyaminartok(&mut runner, goose, bear);
    let pool = pool_mana(&runner);
    assert_eq!(pool[0], (ManaType::Green, vec![]));
    assert_eq!(pool[1..], oyaminartok_mana("Blue Creature"));

    // Face up, Willbender is a blue creature spell. Face down it is not blue.
    assert!(can_cast_object_now(runner.state(), P0, willbender));
    let face_down = GameAction::PlayFaceDown {
        object_id: willbender,
        card_id: runner.state().objects[&willbender].card_id,
    };
    let mut control = GameRunner::from_state(runner.state().clone());
    assert!(runner.act(face_down.clone()).is_err());
    assert_eq!(pool_mana(&runner), pool);
    assert_eq!(runner.state().objects[&willbender].zone, Zone::Hand);
    // Control: the same cast is accepted with unrestricted mana.
    control.state_mut().players[0].mana_pool.clear();
    for _ in 0..3 {
        control
            .state_mut()
            .add_mana_to_pool(P0, unrestricted(ManaType::Blue))
            .unwrap();
    }
    control.act(face_down).unwrap();
    assert_eq!(control.state().objects[&willbender].zone, Zone::Stack);

    runner
        .cast(oracle)
        .resolve()
        .assert_zone(&[oracle], Zone::Battlefield);
    assert_eq!(pool_mana(&runner), oyaminartok_mana("Blue Creature")[..2]);
}

/// CR 105.3: Painter's Servant adds blue to other spells, so a colorless creature card is a
/// blue creature spell.
#[test]
fn oyaminartok_mana_pays_for_a_creature_spell_that_painters_servant_makes_blue() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    let bear = game.add_real_card(P0, "Oyaminartok, Polar Werebear", Zone::Battlefield, db);
    let painter = game.add_real_card(P0, "Painter's Servant", Zone::Hand, db);
    let goose = game.add_real_card(P0, GOOSE, Zone::Hand, db);
    let myr = game.add_real_card(P0, "Alpha Myr", Zone::Hand, db);
    game.with_mana_pool(
        P0,
        [
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Green,
            ManaType::Blue,
        ]
        .map(unrestricted)
        .to_vec(),
    );
    let mut runner = build(game, db);

    let outcome = runner.cast(painter).resolve();
    let WaitingFor::NamedChoice { options, .. } = outcome.final_waiting_for() else {
        panic!("expected Painter's Servant's color prompt");
    };
    let blue = options
        .iter()
        .find(|option| option.eq_ignore_ascii_case("blue"))
        .expect("blue option")
        .clone();
    runner
        .act(GameAction::ChooseOption { choice: blue })
        .unwrap();
    drive_until(&mut runner, settled);

    cast_goose_and_draft_with_oyaminartok(&mut runner, goose, bear);
    assert_eq!(pool_mana(&runner), oyaminartok_mana("Blue Creature"));

    runner
        .cast(myr)
        .resolve()
        .assert_zone(&[myr], Zone::Battlefield);
    assert_eq!(pool_mana(&runner), oyaminartok_mana("Blue Creature")[..1]);
}

/// Gives P0's Painter's Servant (blue) the sacrificial mana ability of `donor` (Generator
/// Servant's "{T}, Sacrifice this creature: Add {C}{C}"), through Agatha's Soul Cauldron,
/// whose exile ability this activates. Sacrificing the Painter for that mana ends its colour
/// effect in the middle of a payment.
fn painter_that_can_sacrifice_itself_for_mana(
    db: &CardDatabase,
    mut game: GameScenario,
    donor: &str,
) -> (GameRunner, ObjectId) {
    let painter = game.add_real_card(P0, "Painter's Servant", Zone::Battlefield, db);
    let cauldron = game.add_real_card(P0, "Agatha's Soul Cauldron", Zone::Battlefield, db);
    let donor = game.add_real_card(P0, donor, Zone::Graveyard, db);
    let mut runner = build(game, db);
    // The colour Painter's Servant's controller chose as it entered.
    runner
        .state_mut()
        .objects
        .get_mut(&painter)
        .unwrap()
        .chosen_attributes
        .push(ChosenAttribute::Color(ManaColor::Blue));
    evaluate_layers(runner.state_mut());
    let exile = ability_where(&runner, cauldron, |effect| {
        matches!(effect, Effect::ChangeZone { .. })
    });
    runner
        .activate(cauldron, exile)
        .target_objects(&[donor, painter])
        .resolve()
        .assert_zone(&[donor], Zone::Exile);
    (runner, painter)
}

/// The index of `source`'s first ability whose effect `wanted` accepts.
fn ability_where(runner: &GameRunner, source: ObjectId, wanted: fn(&Effect) -> bool) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| wanted(ability.effect.as_ref()))
        .expect("the ability is there")
}

fn announce(runner: &mut GameRunner, spell: ObjectId, payment_mode: CastPaymentMode) {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode,
        })
        .expect("announce the spell");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ),
        "expected the payment step, got {:?}",
        runner.state().waiting_for
    );
}

/// Oyaminartok's {U}{U}{U} for blue creature spells, Painter's Servant able to sacrifice
/// itself for {C}{C}, and `spell` in P0's hand, beside whatever `lands` names.
fn oyaminartok_mana_beside_the_painter(
    db: &CardDatabase,
    spell: &str,
    lands: &[&str],
) -> (GameRunner, ObjectId, ObjectId, Vec<ObjectId>) {
    let mut game = scenario(Phase::PreCombatMain, db);
    let bear = game.add_real_card(P0, "Oyaminartok, Polar Werebear", Zone::Battlefield, db);
    let goose = game.add_real_card(P0, GOOSE, Zone::Hand, db);
    let spell = game.add_real_card(P0, spell, Zone::Hand, db);
    let lands = lands
        .iter()
        .map(|land| game.add_real_card(P0, land, Zone::Battlefield, db))
        .collect();
    game.with_mana_pool(
        P0,
        [ManaType::Green, ManaType::Blue].map(unrestricted).to_vec(),
    );
    let (mut runner, painter) =
        painter_that_can_sacrifice_itself_for_mana(db, game, "Generator Servant");
    cast_goose_and_draft_with_oyaminartok(&mut runner, goose, bear);
    assert_eq!(pool_mana(&runner), oyaminartok_mana("Blue Creature"));
    (runner, painter, spell, lands)
}

/// CR 601.2g-h + CR 106.6 + CR 611.3b: mana abilities are activated before costs are paid.
/// The only {C} for Glaring Fleshraker's {2}{C} is the Painter's, sacrificing it ends the
/// effect that made the spell blue, and Oyaminartok's mana can no longer pay. The cast is
/// refused.
#[test]
fn oyaminartok_mana_stops_paying_when_the_automatic_payment_sacrifices_painters_servant() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let (mut runner, painter, spell, _) =
        oyaminartok_mana_beside_the_painter(db, "Glaring Fleshraker", &[]);

    assert!(!can_cast_object_now(runner.state(), P0, spell));
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect_err("two unrestricted mana cannot pay {2}{C}");

    assert_eq!(runner.state().objects[&painter].zone, Zone::Battlefield);
    assert_eq!(pool_mana(&runner), oyaminartok_mana("Blue Creature"));
}

/// The same board with two Mountains: the automatic payment sacrifices the Painter for {C}
/// and then taps a Mountain for what the blue mana no longer pays.
#[test]
fn other_mana_pays_for_the_spell_after_painters_servant_is_sacrificed() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let (mut runner, painter, spell, lands) =
        oyaminartok_mana_beside_the_painter(db, "Glaring Fleshraker", &["Mountain", "Mountain"]);

    assert!(can_cast_object_now(runner.state(), P0, spell));
    runner.cast(spell).resolve();

    assert_eq!(runner.state().objects[&spell].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&painter].zone, Zone::Graveyard);
    // The Painter's second {C} pays one of the {2}, so one Mountain is enough.
    let tapped = lands
        .iter()
        .filter(|land| runner.state().objects[land].tapped);
    assert_eq!(tapped.count(), 1);
    let restricted = pool_mana(&runner)
        .into_iter()
        .filter(|(_, restrictions)| !restrictions.is_empty())
        .collect::<Vec<_>>();
    assert_eq!(restricted, oyaminartok_mana("Blue Creature"));
}

/// The cast is announced while a Wastes can pay {C}. In the payment step the Wastes'
/// mana goes into Prismatic Lens for {R}, so confirming makes the automatic payment take
/// {C} from the Painter, and {R}{C}{C} cannot pay Thought-Knot Seer's {3}{C}.
#[test]
fn the_payment_step_refuses_blue_mana_when_it_sacrifices_painters_servant() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let (mut runner, painter, spell, lands) =
        oyaminartok_mana_beside_the_painter(db, "Thought-Knot Seer", &["Wastes", "Prismatic Lens"]);
    let lens = lands[1];

    announce(&mut runner, spell, CastPaymentMode::Manual);
    // "{1}, {T}: Add one mana of any color." is the Lens's second ability.
    runner
        .act(GameAction::ActivateAbility {
            source_id: lens,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("filter the Wastes' mana");
    runner
        .act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(ManaType::Red),
            count: 1,
        })
        .expect("choose red");
    assert!(runner.state().objects[&lands[0]].tapped);
    runner
        .act(GameAction::PassPriority)
        .expect_err("{R}{C}{C} cannot pay {3}{C}");

    assert_eq!(runner.state().objects[&painter].zone, Zone::Battlefield);
    let restricted = pool_mana(&runner)
        .into_iter()
        .filter(|(_, restrictions)| !restrictions.is_empty())
        .collect::<Vec<_>>();
    assert_eq!(restricted, oyaminartok_mana("Blue Creature"));
}

/// The other way round, and for an ability: Eldrazi Temple's mana is only for colorless
/// Eldrazi. Eldrazi Displacer is blue until the automatic payment sacrifices the Painter,
/// and then the Temple's mana pays.
#[test]
fn eldrazi_temple_mana_pays_an_ability_once_painters_servant_is_sacrificed() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    let displacer = game.add_real_card(P0, "Eldrazi Displacer", Zone::Battlefield, db);
    let temple = game.add_real_card(P0, "Eldrazi Temple", Zone::Battlefield, db);
    let myr = game.add_real_card(P1, "Alpha Myr", Zone::Battlefield, db);
    let (mut runner, painter) =
        painter_that_can_sacrifice_itself_for_mana(db, game, "Generator Servant");

    // "{T}: Add {C}{C}" is the Temple's second ability.
    runner
        .act(GameAction::ActivateAbility {
            source_id: temple,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap the Temple for two");
    assert_eq!(pool_mana(&runner).len(), 2);
    assert!(!pool_mana(&runner)[0].1.is_empty(), "restricted mana");

    let exile = ability_where(&runner, displacer, |effect| {
        !matches!(effect, Effect::Mana { .. })
    });
    assert!(can_activate_ability_now(
        runner.state(),
        P0,
        displacer,
        exile
    ));
    runner
        .activate(displacer, exile)
        .target_object(myr)
        .resolve();

    assert_eq!(runner.state().objects[&painter].zone, Zone::Graveyard);
    assert!(runner.state().objects[&myr].tapped, "the ability resolved");
}

/// A second Painter's Servant keeps the spell blue after the first is sacrificed, so
/// Oyaminartok's mana still pays.
#[test]
fn a_second_painters_servant_keeps_oyaminartok_mana_usable() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let (mut runner, painter, spell, others) =
        oyaminartok_mana_beside_the_painter(db, "Glaring Fleshraker", &["Painter's Servant"]);
    runner
        .state_mut()
        .objects
        .get_mut(&others[0])
        .unwrap()
        .chosen_attributes
        .push(ChosenAttribute::Color(ManaColor::Blue));
    evaluate_layers(runner.state_mut());

    runner.cast(spell).resolve();

    assert_eq!(runner.state().objects[&spell].zone, Zone::Battlefield);
    assert_eq!(runner.state().objects[&painter].zone, Zone::Graveyard);
    assert!(pool_mana(&runner).len() < 3, "blue mana was spent");
}

/// CR 608.2h: the sacrificed creature is also the source of the ability being paid for, so
/// the mana restriction reads it as it last existed: a blue Eldrazi. Its card in the
/// graveyard is a colorless one, and that must not make Eldrazi Temple's mana usable.
#[test]
fn eldrazi_temple_mana_does_not_follow_a_sacrificed_source_into_the_graveyard() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    // Every creature card and creature P0 owns is an Eldrazi.
    game.add_real_card(P0, "Maskwood Nexus", Zone::Battlefield, db);
    let temple = game.add_real_card(P0, "Eldrazi Temple", Zone::Battlefield, db);
    let displacer = game.add_real_card(P0, "Eldrazi Displacer", Zone::Graveyard, db);
    let myr = game.add_real_card(P1, "Alpha Myr", Zone::Battlefield, db);
    let (mut runner, painter) =
        painter_that_can_sacrifice_itself_for_mana(db, game, "Generator Servant");
    runner.state_mut().all_creature_types = db.creature_type_vocabulary().to_vec();
    // A second turn's exile: the Painter gets the Displacer's ability too.
    let cauldron = object_named(runner.state(), "Agatha's Soul Cauldron");
    runner
        .state_mut()
        .objects
        .get_mut(&cauldron)
        .unwrap()
        .tapped = false;
    let exile = ability_where(&runner, cauldron, |effect| {
        matches!(effect, Effect::ChangeZone { .. })
    });
    runner
        .activate(cauldron, exile)
        .target_objects(&[displacer, painter])
        .resolve()
        .assert_zone(&[displacer], Zone::Exile);
    runner
        .act(GameAction::ActivateAbility {
            source_id: temple,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap the Temple for two");
    assert!(runner.state().objects[&painter]
        .card_types
        .subtypes
        .iter()
        .any(|subtype| subtype == "Eldrazi"));

    let blink = ability_where(&runner, painter, |effect| {
        !matches!(effect, Effect::Mana { .. })
    });
    assert!(!can_activate_ability_now(
        runner.state(),
        P0,
        painter,
        blink
    ));
    assert_eq!(runner.state().objects[&painter].zone, Zone::Battlefield);
    assert!(runner.state().objects[&myr].zone == Zone::Battlefield);
}

/// CR 107.4f + CR 601.2b: Kardur's {B} can be paid with life under K'rrik. Tinder Wall's
/// "Sacrifice this creature: Add {R}{R}" on the Painter pays {R}, which ends the blue
/// mana's use, and the Wastes then pays a generic mana. The caster is still asked before
/// life is paid.
#[test]
fn life_is_not_paid_unasked_after_painters_servant_is_sacrificed() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    let bear = game.add_real_card(P0, "Oyaminartok, Polar Werebear", Zone::Battlefield, db);
    let goose = game.add_real_card(P0, GOOSE, Zone::Hand, db);
    let spell = game.add_real_card(P0, "Kardur, Doomscourge", Zone::Hand, db);
    game.add_real_card(P0, "K'rrik, Son of Yawgmoth", Zone::Battlefield, db);
    let wastes = game.add_real_card(P0, "Wastes", Zone::Battlefield, db);
    game.with_mana_pool(
        P0,
        [ManaType::Green, ManaType::Blue].map(unrestricted).to_vec(),
    );
    let (mut runner, painter) = painter_that_can_sacrifice_itself_for_mana(db, game, "Tinder Wall");
    cast_goose_and_draft_with_oyaminartok(&mut runner, goose, bear);
    let life = runner.state().players[0].life;

    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: Vec::new(),
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("announce Kardur");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PhyrexianPayment { player: P0, .. }
        ),
        "expected the life payment to be asked, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().players[0].life, life);

    runner
        .act(GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayLife],
        })
        .expect("pay life for {B}");
    assert_eq!(runner.state().players[0].life, life - 2);
    assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&painter].zone, Zone::Graveyard);
    assert!(runner.state().objects[&wastes].tapped);
}

/// The same for an ability: Fathom Feeder's {3}{U}{B}, with {B} payable with life under
/// K'rrik. The Painter's {C}{C} and Eldrazi Temple's pay the rest once the Feeder is
/// colorless again, and the player is still asked before life is paid.
#[test]
fn life_is_not_paid_unasked_for_an_ability_after_painters_servant_is_sacrificed() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    let feeder = game
        .add_creature_from_oracle(P0, "Fathom Feeder", 1, 1, FATHOM_FEEDER)
        .with_subtypes(vec!["Eldrazi", "Drone"])
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Black],
            generic: 0,
        })
        .id();
    game.add_real_card(P0, "K'rrik, Son of Yawgmoth", Zone::Battlefield, db);
    let temple = game.add_real_card(P0, "Eldrazi Temple", Zone::Battlefield, db);
    game.add_real_card(P0, "Alpha Myr", Zone::Library, db);
    game.add_real_card(P1, "Alpha Myr", Zone::Library, db);
    let (mut runner, painter) =
        painter_that_can_sacrifice_itself_for_mana(db, game, "Generator Servant");
    runner
        .act(GameAction::ActivateAbility {
            source_id: temple,
            ability_index: 1,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("tap the Temple for two");
    let life = runner.state().players[0].life;

    let draw = ability_where(&runner, feeder, |effect| {
        matches!(effect, Effect::Draw { .. })
    });
    runner
        .act(GameAction::ActivateAbility {
            source_id: feeder,
            ability_index: draw,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Fathom Feeder");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::PhyrexianPayment { player: P0, .. }
        ),
        "expected the life payment to be asked, got {:?}",
        runner.state().waiting_for
    );
    assert_eq!(runner.state().players[0].life, life);

    runner
        .act(GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayLife],
        })
        .expect("pay life for {B}");
    assert_eq!(runner.state().players[0].life, life - 2);
    assert_eq!(runner.state().objects[&painter].zone, Zone::Graveyard);
    assert!(pool_mana(&runner).is_empty());
    assert_eq!(runner.state().stack.len(), 1);
}

const FATHOM_FEEDER: &str = "Devoid (This card has no color.)\n\
    Deathtouch\n\
    Ingest (Whenever this creature deals combat damage to a player, that player exiles the top \
    card of their library.)\n\
    {3}{U}{B}: Draw a card. Each opponent exiles the top card of their library.";

/// Remove the list of every spellbook instruction. v0.148.0 did not write it.
fn strip_new_spellbook_keys(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            if fields.get("type").and_then(Value::as_str) == Some("DraftFromSpellbook") {
                fields.remove("book");
            }
            for field in fields.values_mut() {
                strip_new_spellbook_keys(field);
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_new_spellbook_keys(item);
            }
        }
        _ => {}
    }
}

fn restore_spellbook_game(save: Value, db: &CardDatabase) -> GameRunner {
    try_restore_spellbook_game(save, db, |_| {}).expect("restore finalizes")
}

fn try_restore_spellbook_game(
    save: Value,
    db: &CardDatabase,
    install_runtime: impl FnOnce(&mut GameState),
) -> Result<GameRunner, PersistedRestoreError> {
    serde_json::from_value::<PersistedGameState>(save)
        .expect("save with a pending draft instruction decodes")
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .expect("restore prepares")
        .finalize_after_rehydration(|state| {
            rehydrate_game_from_card_db_with_finalization(
                state,
                db,
                CardDbRehydrationFinalization::Defer,
            );
            install_runtime(state);
            Ok(())
        })
        .map(GameRunner::from_state)
}

fn disenchant_artifact(runner: &mut GameRunner, disenchant: ObjectId, artifact: ObjectId) {
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    runner.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    runner.cast(disenchant).target_object(artifact).commit();
    // CR 117.4: resolving Disenchant must leave the lower stack entry pending.
    runner.pass_both_players();
    // CR 701.8a: destroying the artifact moves it to its owner's graveyard.
    assert_eq!(runner.state().objects[&artifact].zone, Zone::Graveyard);
}

fn finish_key_draft(
    runner: &mut GameRunner,
    source: ObjectId,
    filler: ObjectId,
    book: &[&str],
    branch: &str,
) -> ObjectId {
    assert_top_draft_trigger(runner.state(), source);
    let pending_after = runner.state().stack.len() - 1;
    runner.pass_both_players();
    assert!(
        at_draft(runner.state()),
        "{branch}: Key must offer a draft, got {:?}",
        runner.state().waiting_for
    );
    let (player, draft_source, options) = pending_draft(runner.state());
    assert_eq!((player, draft_source), (P0, source), "{branch}");
    assert_three_card_offer(&options, book);
    submit(runner, &options[0]);
    let drafted = runner.state().players[0]
        .hand
        .iter()
        .copied()
        .find(|&id| id != filler && runner.state().objects[&id].name == options[0])
        .expect("the chosen card was conjured into hand");
    assert_eq!(
        runner.state().objects[&drafted].zone,
        Zone::Hand,
        "{branch}"
    );

    // CR 608.2c + CR 701.9b: only after drafting does Key ask its
    // controller to choose a card to discard.
    let WaitingFor::DiscardChoice {
        player: P0,
        source_id,
        count: 1,
        up_to: false,
        cards,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("{branch}: the draft must resume into a mandatory discard");
    };
    assert_eq!(*source_id, source, "{branch}");
    assert_eq!(cards.len(), 2, "{branch}");
    assert!(
        cards.contains(&filler) && cards.contains(&drafted),
        "{branch}"
    );
    runner
        .act(GameAction::SelectCards {
            cards: vec![filler],
        })
        .unwrap();
    // CR 701.9a: the chosen card leaves hand; the other card stays.
    assert_eq!(
        runner.state().objects[&filler].zone,
        Zone::Graveyard,
        "{branch}"
    );
    assert_eq!(
        runner.state().objects[&drafted].zone,
        Zone::Hand,
        "{branch}"
    );
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_eq!(runner.state().stack.len(), pending_after, "{branch}");
    drafted
}

#[test]
fn native_key_drafts_then_discards_from_legacy_save_after_disenchant() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let book: Vec<&str> = db
        .get_face_by_name(KEY)
        .unwrap()
        .metadata
        .spellbook
        .iter()
        .map(String::as_str)
        .collect();
    let mut game = scenario(Phase::PreCombatMain, db);
    let key = game.add_real_card(P0, KEY, Zone::Hand, db);
    let filler = game.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let disenchant = game.add_real_card(P1, "Disenchant", Zone::Hand, db);
    for _ in 0..4 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    for _ in 0..2 {
        game.add_real_card(P1, "Plains", Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    assert_real_spellbook(&runner, key, &book);

    runner.cast(key).commit();
    runner.pass_both_players();
    assert_only_draft_trigger(runner.state(), key);
    let battlefield_incarnation = runner.state().objects[&key].incarnation;
    disenchant_artifact(&mut runner, disenchant, key);
    assert_only_draft_trigger(runner.state(), key);

    // CR 113.7a + CR 400.7: save after the source has left, while the
    // trigger remains pending. The old format has no spellbook snapshot.
    let mut save =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    strip_new_spellbook_keys(&mut save);
    let mut restored = restore_spellbook_game(save, db);
    let dead_key = &restored.state().objects[&key];
    assert_eq!(dead_key.zone, Zone::Graveyard);
    assert_ne!(dead_key.incarnation, battlefield_incarnation);
    finish_key_draft(&mut restored, key, filler, &book, "legacy native Key");
}

/// Make every record of the card `from` name the card `face`.
fn rename_face(value: &mut Value, from: &str, face: &Value) {
    match value {
        Value::Object(fields) => {
            if fields.get("printed_ref").is_some_and(|printed| {
                printed.get("face_name").and_then(Value::as_str) == Some(from)
            }) {
                fields.insert("printed_ref".to_string(), face.clone());
            }
            fields
                .values_mut()
                .for_each(|field| rename_face(field, from, face));
        }
        Value::Array(items) => items
            .iter_mut()
            .for_each(|item| rename_face(item, from, face)),
        _ => {}
    }
}

/// Restore as the released hosts do, with the card database installed.
fn restore_with_card_db(save: Value) -> Result<GameRunner, PersistedRestoreError> {
    let db = battlefield_spellbook_database_arc();
    try_restore_spellbook_game(save, db, |state| {
        engine::game::install_card_db(state, std::sync::Arc::clone(db));
    })
}

fn current_save(runner: &GameRunner) -> Value {
    serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap()
}

/// Save the game as v0.148.0 wrote it, with no list on any spellbook instruction.
fn older_save(runner: &GameRunner) -> Value {
    let mut save =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    strip_new_spellbook_keys(&mut save);
    assert!(!save.to_string().contains("\"book\""));
    save
}

/// A save from before `SpellbookSelection` wrote `random: false` for a draft, which the
/// loader reads as a choice from the whole book.
fn write_drafts_as_not_random(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            if fields.get("type").and_then(Value::as_str) == Some("DraftFromSpellbook")
                && fields.remove("selection").is_some()
            {
                fields.insert("random".to_string(), Value::Bool(false));
            }
            fields.values_mut().for_each(write_drafts_as_not_random);
        }
        Value::Array(items) => items.iter_mut().for_each(write_drafts_as_not_random),
        _ => {}
    }
}

/// CR 113.7a: the waiting trigger of a printed Key to the Archive in an older save has no list
/// and uses the one its source carries. The oldest saves offered the whole list.
#[test]
fn a_printed_keys_waiting_trigger_from_an_older_save_uses_its_sources_spellbook() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let book: HashSet<_> = db
        .get_face_by_name(KEY)
        .unwrap()
        .metadata
        .spellbook
        .iter()
        .cloned()
        .collect();
    let mut game = scenario(Phase::PreCombatMain, db);
    let key = game.add_real_card(P0, KEY, Zone::Hand, db);
    for _ in 0..4 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    runner.cast(key).commit();
    runner.pass_both_players();
    assert_only_draft_trigger(runner.state(), key);

    let draft = older_save(&runner);
    let mut whole_book = draft.clone();
    write_drafts_as_not_random(&mut whole_book);
    for (save, offered) in [(draft, 3), (whole_book, book.len())] {
        let mut restored = restore_spellbook_game(save, db);
        assert_only_draft_trigger(restored.state(), key);
        assert!(matches!(
            restored.state().stack[0].ability().unwrap().effect,
            Effect::DraftFromSpellbook { book: None, .. }
        ));
        restored.pass_both_players();
        let (_, _, options) = pending_draft(restored.state());
        assert_eq!(options.len(), offered);
        assert!(options.iter().all(|name| book.contains(name)));
    }
}

/// Blood Age Muster's trigger that fired this turn does not fire again after an older save is
/// loaded, although the loaded trigger gains its list.
#[test]
fn blood_age_muster_triggers_once_each_turn_across_loading_an_older_save() {
    let db = battlefield_spellbook_database();
    let mut game = scenario(Phase::PreCombatMain, db);
    let muster = game.add_real_card(P0, "Blood Age Muster", Zone::Battlefield, db);
    let [first, second] = [(); 2].map(|()| {
        let card = game.add_real_card(P0, "Island", Zone::Graveyard, db);
        let cling = game.add_real_card(P0, "Cling to Dust", Zone::Hand, db);
        game.add_real_card(P0, "Swamp", Zone::Battlefield, db);
        (cling, card)
    });
    let mut runner = build(game, db);
    let exile_from_graveyard = |runner: &mut GameRunner, (cling, card): (ObjectId, ObjectId)| {
        let mut events = runner
            .cast(cling)
            .target_object(card)
            .resolve()
            .events()
            .to_vec();
        events.extend(drive_until(runner, settled).events);
        assert_eq!(runner.state().objects[&card].zone, Zone::Exile);
        events
            .iter()
            .filter(|event| matches!(event, GameEvent::ObjectConjured { .. }))
            .count()
    };
    let list = |runner: &GameRunner| {
        let trigger = &runner.state().objects[&muster].base_trigger_definitions[0];
        match trigger.execute.as_ref().unwrap().effect.as_ref() {
            Effect::DraftFromSpellbook { book, .. } => book.as_deref().cloned(),
            other => panic!("expected Blood Age Muster's draft, got {other:?}"),
        }
    };
    let printed = list(&runner);
    assert_eq!(printed.as_ref().map(Vec::len), Some(10));

    // Reach-guard: a loaded trigger that has not fired this turn fires.
    let mut unspent = restore_spellbook_game(older_save(&runner), db);
    assert_eq!(exile_from_graveyard(&mut unspent, second), 1);

    assert_eq!(exile_from_graveyard(&mut runner, first), 1);
    let mut restored = restore_spellbook_game(older_save(&runner), db);
    assert_eq!(list(&restored), printed);
    assert_eq!(exile_from_graveyard(&mut restored, second), 0);
}

/// CR 602.5b: Locus of Enlightenment, crafted with Oyaminartok, used Oyaminartok's ability this
/// turn. After an older save is loaded the ability gains its list and is still used up.
///
/// The Enigma Jewel's craft ability is not implemented, so the test links the crafted card.
#[test]
fn locus_activates_oyaminartoks_ability_once_each_turn_across_loading_an_older_save() {
    const BEAR: &str = "Oyaminartok, Polar Werebear";
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let book: Vec<&str> = db
        .get_face_by_name(BEAR)
        .unwrap()
        .metadata
        .spellbook
        .iter()
        .map(String::as_str)
        .collect();
    let mut game = scenario(Phase::PreCombatMain, db);
    let locus = game.add_real_card(P0, "Locus of Enlightenment", Zone::Battlefield, db);
    let bear = game.add_real_card(P0, BEAR, Zone::Exile, db);
    let geese = [(); 2].map(|()| game.add_real_card(P0, GOOSE, Zone::Hand, db));
    for land in ["Forest", "Forest", "Island", "Island"] {
        game.add_real_card(P0, land, Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    for goose in geese {
        runner.cast(goose).resolve();
    }
    assert!(settled(runner.state()));

    // CR 702.167c: Oyaminartok is an exiled card used to craft Locus. An older version kept no
    // list on its ability, so the use it recorded has none.
    let state = runner.state_mut();
    state.exile_links.push(ExileLink {
        exiled_id: bear,
        source_id: locus,
        kind: ExileLinkKind::CraftMaterial,
        supplier: None,
    });
    let object = state.objects.get_mut(&bear).unwrap();
    for abilities in [&mut object.abilities, &mut object.base_abilities] {
        for ability in std::sync::Arc::make_mut(abilities) {
            if let Effect::DraftFromSpellbook { book, .. } = ability.effect.as_mut() {
                assert!(book.take().is_some());
            }
        }
    }
    evaluate_layers(state);

    let granted = |state: &GameState| {
        state.objects[&locus]
            .abilities
            .iter()
            .enumerate()
            .find_map(|(index, ability)| match ability.effect.as_ref() {
                Effect::DraftFromSpellbook { book, .. } => Some((index, book.clone())),
                _ => None,
            })
            .expect("Locus has Oyaminartok's ability")
    };
    let activate = |runner: &mut GameRunner| {
        let (ability_index, _) = granted(runner.state());
        runner.act(GameAction::ActivateAbility {
            source_id: locus,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
    };
    let sacrifice_food = |runner: &mut GameRunner| {
        let WaitingFor::PayCost {
            kind: PayCostKind::Sacrifice,
            choices,
            ..
        } = &runner.state().waiting_for
        else {
            panic!(
                "expected the Food sacrifice cost, got {:?}",
                runner.state().waiting_for
            );
        };
        let food = choices[0];
        runner
            .act(GameAction::SelectCards { cards: vec![food] })
            .unwrap();
        if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
            runner.act(GameAction::PassPriority).unwrap();
        }
    };

    assert_eq!(granted(runner.state()).1, None);
    activate(&mut runner).unwrap();
    sacrifice_food(&mut runner);
    drive_until(&mut runner, settled);

    let mut restored = restore_spellbook_game(older_save(&runner), db);
    let (index, list) = granted(restored.state());
    assert_eq!(list.as_deref(), Some(&names(&book)));
    assert!(!can_activate_ability_now(
        restored.state(),
        P0,
        locus,
        index
    ));
    assert!(activate(&mut restored).is_err());

    // Reach-guard: only the use this turn stood in the way, and the ability drafts from
    // Oyaminartok's list.
    restored.state_mut().activated_abilities_this_turn.clear();
    activate(&mut restored).unwrap();
    sacrifice_food(&mut restored);
    drive_until(&mut restored, at_draft);
    let (_, _, options) = pending_draft(restored.state());
    assert_three_card_offer(&options, &book);
}

fn key_copy_drafts_through_restore(destroy_in_response: bool) {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let key_face = db.get_face_by_name(KEY).unwrap();
    let steel_face = db.get_face_by_name(STEEL).unwrap();
    let book: Vec<&str> = key_face
        .metadata
        .spellbook
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(book.len(), 15, "the fixture carries the real Key spellbook");
    let key_ref = printed_ref_from_face(key_face).expect("Key has a printed reference");
    let steel_ref = printed_ref_from_face(steel_face).expect("Steel has a printed reference");

    let mut game = scenario(Phase::PreCombatMain, db);
    let key = game.add_real_card(P1, KEY, Zone::Battlefield, db);
    let steel = game.add_real_card(P0, STEEL, Zone::Hand, db);
    let filler = game.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let disenchant = game.add_real_card(P1, "Disenchant", Zone::Hand, db);
    for _ in 0..3 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    for _ in 0..2 {
        game.add_real_card(P1, "Plains", Zone::Battlefield, db);
    }
    let mut control = build(game, db);
    assert_real_spellbook(&control, key, &book);

    control.cast(steel).commit();
    control.pass_both_players();
    choose_copy(&mut control, steel, key);
    assert_only_draft_trigger(control.state(), steel);

    let save = serde_json::to_value(PersistedGameState::capture(control.state().clone())).unwrap();
    let restored = restore_spellbook_game(save.clone(), db);
    let mut legacy_save = save;
    strip_new_spellbook_keys(&mut legacy_save);
    let legacy = restore_spellbook_game(legacy_save, db);
    for (branch, mut runner) in [
        ("no reload", control),
        ("current save", restored),
        ("legacy save", legacy),
    ] {
        assert_only_draft_trigger(runner.state(), steel);
        let copy = &runner.state().objects[&steel];
        assert_eq!(copy.zone, Zone::Battlefield, "{branch}");
        assert_eq!(copy.name, KEY, "{branch}");
        assert_eq!(copy.base_name, STEEL, "{branch}");
        assert_eq!(copy.printed_ref.as_ref(), Some(&key_ref), "{branch}");
        assert!(copy.tapped, "{branch}: the copy entered tapped");

        if destroy_in_response {
            // CR 113.7a: the trigger is independent of the source. The
            // draft must not read the new graveyard object's printed face.
            disenchant_artifact(&mut runner, disenchant, steel);
        }
        finish_key_draft(&mut runner, steel, filler, &book, branch);

        if !destroy_in_response {
            disenchant_artifact(&mut runner, disenchant, steel);
        }
        // CR 400.7: the card in the graveyard is Steel, not the battlefield copy.
        let steel = &runner.state().objects[&steel];
        assert_eq!(steel.zone, Zone::Graveyard, "{branch}");
        assert_eq!(steel.name, STEEL, "{branch}");
        assert_eq!(steel.printed_ref.as_ref(), Some(&steel_ref), "{branch}");
        assert!(steel.spellbook.is_empty(), "{branch}");
        assert!(steel.trigger_definitions.is_empty(), "{branch}");
        assert!(settled(runner.state()), "{branch}");
    }
}

#[test]
fn sculpting_steel_copy_of_key_drafts_then_discards_through_restore() {
    key_copy_drafts_through_restore(false);
}

#[test]
fn sculpting_steel_copy_of_key_drafts_after_it_is_destroyed_through_restore() {
    key_copy_drafts_through_restore(true);
}

fn choose_copy(runner: &mut GameRunner, copy: ObjectId, original: ObjectId) {
    // CR 614.1c + CR 614.12a: the optional replacement and choice occur
    // before it enters. CR 707.5: the resulting copy has the original's enters trigger.
    let WaitingFor::ReplacementChoice {
        player: P0,
        kind: ReplacementChoiceKind::OptionalBranch,
        candidates,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected an optional copy replacement");
    };
    assert_eq!(candidates.len(), 2);
    assert!(candidates
        .iter()
        .all(|candidate| candidate.source_id == copy));
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .unwrap();
    let WaitingFor::CopyTargetChoice {
        player: P0,
        source_id,
        valid_targets,
        ..
    } = &runner.state().waiting_for
    else {
        panic!("expected a choice of permanent");
    };
    assert_eq!(*source_id, copy);
    assert!(valid_targets.contains(&original));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(original)),
        })
        .unwrap();
}

fn key_copy_leaves_with_pending_draft(
    db: &CardDatabase,
    response: &str,
) -> (GameRunner, ObjectId, ObjectId) {
    let mut game = scenario(Phase::PreCombatMain, db);
    let key = game.add_real_card(P1, KEY, Zone::Battlefield, db);
    let steel = game.add_real_card(P0, STEEL, Zone::Hand, db);
    let filler = game.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    let response_spell = game.add_real_card(P1, response, Zone::Hand, db);
    for _ in 0..3 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    game.add_real_card(P1, "Island", Zone::Battlefield, db);
    game.add_real_card(P1, "Plains", Zone::Battlefield, db);
    let mut runner = build(game, db);
    runner.cast(steel).commit();
    runner.pass_both_players();
    choose_copy(&mut runner, steel, key);
    assert_only_draft_trigger(runner.state(), steel);
    let first_incarnation = runner.state().objects[&steel].incarnation;

    // CR 117.4 + CR 113.7a: the response resolves while the first draft
    // trigger remains on the stack, independent of the departed copy.
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(response_spell).target_object(steel).commit();
    runner.pass_both_players();
    if response == "Planar Incision" {
        choose_copy(&mut runner, steel, key);
        assert_eq!(runner.state().stack.len(), 2);
        assert_top_draft_trigger(runner.state(), steel);
    } else {
        assert_eq!(runner.state().objects[&steel].zone, Zone::Graveyard);
        assert_only_draft_trigger(runner.state(), steel);
    }
    // CR 400.7: Steel is no longer the source incarnation of the first trigger.
    assert_ne!(
        runner.state().objects[&steel].incarnation,
        first_incarnation
    );
    (runner, steel, filler)
}

#[test]
fn sculpting_steel_legacy_spellbook_restores_both_drafts_after_planar_incision() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let book: Vec<_> = db
        .get_face_by_name(KEY)
        .unwrap()
        .metadata
        .spellbook
        .iter()
        .map(String::as_str)
        .collect();
    let (runner, steel, filler) = key_copy_leaves_with_pending_draft(db, "Planar Incision");
    let current =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let mut legacy = current.clone();
    strip_new_spellbook_keys(&mut legacy);
    for (branch, save) in [("current save", current), ("legacy save", legacy)] {
        let mut restored = restore_spellbook_game(save, db);
        let first_pick = finish_key_draft(&mut restored, steel, filler, &book, branch);
        finish_key_draft(&mut restored, steel, first_pick, &book, branch);
    }
}

#[test]
fn sculpting_steel_legacy_spellbook_restores_draft_after_copy_is_gone() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let book: Vec<_> = db
        .get_face_by_name(KEY)
        .unwrap()
        .metadata
        .spellbook
        .iter()
        .map(String::as_str)
        .collect();
    let (runner, steel, filler) = key_copy_leaves_with_pending_draft(db, "Disenchant");
    let mut save =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    strip_new_spellbook_keys(&mut save);
    let mut restored = restore_spellbook_game(save, db);
    finish_key_draft(&mut restored, steel, filler, &book, "legacy departed copy");
}

/// A save of the current version is never refused for a waiting draft, neither with the copy on
/// the battlefield nor after it left, with or without coming back.
#[test]
fn a_current_save_with_a_copied_draft_trigger_waiting_always_loads() {
    let db = std::sync::Arc::new(CardDatabase::from_integration_fixture_cached().unwrap());
    let book: Vec<_> = db.get_face_by_name(KEY).unwrap().metadata.spellbook.clone();
    let book: Vec<&str> = book.iter().map(String::as_str).collect();
    let mut game = scenario(Phase::PreCombatMain, &db);
    let key = game.add_real_card(P1, KEY, Zone::Battlefield, &db);
    let steel = game.add_real_card(P0, STEEL, Zone::Hand, &db);
    let filler = game.add_real_card(P0, "Grizzly Bears", Zone::Hand, &db);
    for _ in 0..3 {
        game.add_real_card(P0, "Island", Zone::Battlefield, &db);
    }
    let mut on_battlefield = build(game, &db);
    on_battlefield.cast(steel).commit();
    on_battlefield.pass_both_players();
    choose_copy(&mut on_battlefield, steel, key);

    for (case, (runner, steel, filler)) in [
        ("on the battlefield", (on_battlefield, steel, filler)),
        (
            "left",
            key_copy_leaves_with_pending_draft(&db, "Disenchant"),
        ),
        (
            "left and came back",
            key_copy_leaves_with_pending_draft(&db, "Planar Incision"),
        ),
    ] {
        let save =
            serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
        let mut restored = try_restore_spellbook_game(save, &db, |state| {
            engine::game::install_card_db(state, std::sync::Arc::clone(&db));
        })
        .unwrap_or_else(|error| panic!("{case}: {error}"));
        finish_key_draft(&mut restored, steel, filler, &book, case);
    }
}

/// A token copy of Key in an older save has no list on its trigger. A load finds it by the copied
/// card, so Sculpting Steel copies it with the trigger.
#[test]
fn a_copy_of_an_older_key_token_drafts_after_a_load() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let book: Vec<_> = db
        .get_face_by_name(KEY)
        .unwrap()
        .metadata
        .spellbook
        .iter()
        .map(String::as_str)
        .collect();
    let mut game = scenario(Phase::PreCombatMain, db);
    let key = game.add_real_card(P1, KEY, Zone::Battlefield, db);
    let mythos = game.add_real_card(P0, "Mythos of Illuna", Zone::Hand, db);
    let steel = game.add_real_card(P0, STEEL, Zone::Hand, db);
    let filler = game.add_real_card(P0, "Grizzly Bears", Zone::Hand, db);
    for _ in 0..7 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    runner.cast(mythos).target_object(key).commit();
    runner.pass_both_players();
    let [token] = runner.state().last_created_token_ids[..] else {
        panic!("Mythos of Illuna creates one token");
    };
    // The token's own trigger drafts a card and discards Grizzly Bears.
    drive_until(&mut runner, at_draft);
    let (_, _, options) = pending_draft(runner.state());
    submit(&mut runner, &options[0]);
    runner
        .act(GameAction::SelectCards {
            cards: vec![filler],
        })
        .unwrap();
    assert!(settled(runner.state()));
    let first_pick = object_named(runner.state(), &options[0]);

    let mut runner = restore_spellbook_game(older_save(&runner), db);
    assert!(runner.state().objects[&token].spellbook.is_empty());
    runner.cast(steel).commit();
    runner.pass_both_players();
    choose_copy(&mut runner, steel, token);
    assert_only_draft_trigger(runner.state(), steel);
    finish_key_draft(&mut runner, steel, first_pick, &book, "copy of the token");
}

/// CR 702.140e + CR 707.2: Gemrazer over Goblin Influx Array, in an older save, shows a card
/// without a spellbook. A Clone of the pile, which has none either, still conjures from the
/// Array's list after the pile has left.
#[test]
fn a_clone_of_an_older_merged_pile_uses_the_spellbook_of_the_card_under_it() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    game.add_real_card(P0, "Opalescence", Zone::Battlefield, db);
    let array = game.add_real_card(P0, "Goblin Influx Array", Zone::Battlefield, db);
    let gemrazer = game.add_real_card(P0, "Gemrazer", Zone::Hand, db);
    let clone = game.add_real_card(P0, "Clone", Zone::Hand, db);
    let unsummon = game.add_real_card(P0, "Unsummon", Zone::Hand, db);
    for _ in 0..8 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    for _ in 0..3 {
        game.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    let book = runner.state().objects[&array].spellbook.clone();
    runner
        .cast(gemrazer)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(array)
        .commit();
    runner.advance_until_stack_empty();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::MutateMergeChoice { player: P0, .. }
    ));
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .unwrap();
    // CR 500.2: the merge settled the spell, so these passes end the main phase.
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    assert!(settled(runner.state()));
    assert_eq!(runner.state().objects[&array].name, "Gemrazer");

    drive_until(&mut runner, |state| {
        state.phase == Phase::PostCombatMain && settled(state)
    });
    runner.cast(clone).commit();
    runner.pass_both_players();
    choose_copy(&mut runner, clone, array);
    assert!(runner.state().objects[&clone].spellbook.is_empty());
    runner.cast(unsummon).target_object(array).commit();
    runner.pass_both_players();
    assert_eq!(runner.state().objects[&array].zone, Zone::Hand);
    assert!(settled(runner.state()));

    let mut save =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    strip_new_spellbook_keys(&mut save);
    let mut runner = restore_spellbook_game(save, db);
    drive_until(&mut runner, |state| {
        state.phase == Phase::End && !state.stack.is_empty()
    });
    assert_only_draft_trigger(runner.state(), clone);
    let conjured = conjured_until_settled(&mut runner);
    assert_eq!(conjured.len(), 1);
    assert!(book.contains(&conjured[0]));
}

/// CR 702.140e: Gemrazer over Oyaminartok, in an older save. The copy effect names only Gemrazer;
/// the cards of the pile name the one that prints the activated ability.
#[test]
fn an_older_merged_pile_keeps_the_list_of_an_activated_ability_under_it() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    let bear = game.add_real_card(P0, "Oyaminartok, Polar Werebear", Zone::Battlefield, db);
    let gemrazer = game.add_real_card(P0, "Gemrazer", Zone::Hand, db);
    for _ in 0..3 {
        game.add_real_card(P0, "Forest", Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    let book = runner.state().objects[&bear].spellbook.clone();
    assert_eq!(book.len(), 15);
    runner
        .cast(gemrazer)
        .casting_variant(CastingVariant::Mutate)
        .alternative_cast(AlternativeCastDecision::Alternative)
        .target_object(bear)
        .commit();
    runner.advance_until_stack_empty();
    runner
        .act(GameAction::ChooseMutateMergeSide {
            side: MergeSide::Top,
        })
        .unwrap();
    // CR 500.2: the merge settled the spell, so these passes end the main phase.
    runner.act(GameAction::PassPriority).unwrap();
    runner.act(GameAction::PassPriority).unwrap();
    assert!(settled(runner.state()));
    assert_eq!(runner.state().objects[&bear].name, "Gemrazer");

    let restored = restore_spellbook_game(older_save(&runner), db);
    assert_eq!(draft_lists(restored.state(), bear), [Some(book)]);
}

/// CR 608.2c: Clone as Brood Astronomer, saved while its trigger resolves: at "you may sacrifice a
/// land", and at the choice of the land. The rest of the ability drafts from the Planets Spellbook.
#[test]
fn a_clone_of_brood_astronomer_saved_while_its_trigger_resolves_still_drafts() {
    let db = battlefield_spellbook_database();
    let mut game = scenario(Phase::PreCombatMain, db);
    let brood = game.add_real_card(P1, "Brood Astronomer", Zone::Battlefield, db);
    let clone = game.add_real_card(P0, "Clone", Zone::Hand, db);
    for _ in 0..4 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut live = build(game, db);
    live.cast(clone).commit();
    live.pass_both_players();
    choose_copy(&mut live, clone, brood);
    live.pass_both_players();

    let accept = |runner: &mut GameRunner| {
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ));
        runner
            .act(GameAction::DecideOptionalEffect { accept: true })
            .unwrap();
    };
    let sacrifice_and_draft = |mut runner: GameRunner, branch: &str| {
        let WaitingFor::EffectZoneChoice {
            cards,
            effect_kind: EffectKind::Sacrifice,
            ..
        } = &runner.state().waiting_for
        else {
            panic!("{branch}: {:?}", runner.state().waiting_for);
        };
        let land = cards[0];
        runner
            .act(GameAction::SelectCards { cards: vec![land] })
            .unwrap();
        assert!(
            at_draft(runner.state()),
            "{branch}: Brood Astronomer must offer a draft, got {:?}",
            runner.state().waiting_for
        );
        let (player, source, options) = pending_draft(runner.state());
        assert_eq!((player, source), (P0, clone), "{branch}");
        assert_three_card_offer(&options, &PLANETS);
    };

    for (branch, save) in [
        ("current save at the may choice", current_save(&live)),
        ("older save at the may choice", older_save(&live)),
    ] {
        let mut restored = restore_spellbook_game(save, db);
        accept(&mut restored);
        sacrifice_and_draft(restored, branch);
    }
    accept(&mut live);
    for (branch, save) in [
        ("current save at the land choice", current_save(&live)),
        ("older save at the land choice", older_save(&live)),
    ] {
        sacrifice_and_draft(restore_spellbook_game(save, db), branch);
    }
    sacrifice_and_draft(live, "live");
}

/// CR 603.3c + CR 700.2b: Clone as Drover of the Swine, saved while its controller chooses a mode.
/// The first mode conjures from the Three Pigs spellbook.
#[test]
fn a_clone_of_drover_saved_at_its_mode_choice_still_conjures_a_pig() {
    const DROVER: &str = "Drover of the Swine";
    let db = battlefield_spellbook_database();
    let mut game = scenario(Phase::PreCombatMain, db);
    let drover = game.add_real_card(P1, DROVER, Zone::Battlefield, db);
    let clone = game.add_real_card(P0, "Clone", Zone::Hand, db);
    for _ in 0..4 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut live = build(game, db);
    live.cast(clone).commit();
    live.pass_both_players();
    choose_copy(&mut live, clone, drover);
    assert!(matches!(
        live.state().waiting_for,
        WaitingFor::AbilityModeChoice { player: P0, .. }
    ));

    let conjure_a_pig = |mut runner: GameRunner, branch: &str| {
        runner
            .act(GameAction::SelectModes { indices: vec![0] })
            .unwrap();
        runner.pass_both_players();
        assert!(
            at_draft(runner.state()),
            "{branch}: Drover must offer the Three Pigs, got {:?}",
            runner.state().waiting_for
        );
        let (player, source, options) = pending_draft(runner.state());
        assert_eq!((player, source), (P0, clone), "{branch}");
        assert_eq!(
            options,
            ["First Little Pig", "Second Little Pig", "Third Little Pig"],
            "{branch}"
        );
        submit(&mut runner, "Second Little Pig");
        let pig = object_named(runner.state(), "Second Little Pig");
        assert_eq!(
            runner.state().objects[&pig].zone,
            Zone::Battlefield,
            "{branch}"
        );
    };
    conjure_a_pig(
        restore_spellbook_game(current_save(&live), db),
        "current save",
    );
    let older = older_save(&live);
    conjure_a_pig(restore_spellbook_game(older.clone(), db), "older save");

    // The same save, naming a card that the database does not have.
    let mut unknown = printed_ref_from_face(db.get_face_by_name(DROVER).unwrap()).unwrap();
    unknown.face_name.push_str(" (unknown)");
    let unknown = serde_json::to_value(unknown).unwrap();
    let mut unproven = older;
    for carrier in ["stack", "pending_trigger"] {
        rename_face(&mut unproven["state"][carrier], DROVER, &unknown);
    }
    let error = restore_with_card_db(unproven)
        .err()
        .expect("an unproven copied mode must not resume");
    assert!(error
        .to_string()
        .contains("the spellbook of Drover of the Swine can't be determined from this older save"));

    conjure_a_pig(live, "live");
}

/// CR 603.2c + CR 616.1: Xander's Wake, saved in the middle of Wrath of God. The creatures die at
/// one time, and one of them waits for the choice between two replacement effects. The trigger is
/// built after the load, from the definition that the zone change holds.
#[test]
fn xanders_wake_saved_during_a_wrath_still_drafts() {
    xanders_wake_drafts_after_a_save_during_a_wrath(false);
}

#[test]
fn a_copy_of_xanders_wake_saved_during_a_wrath_still_drafts() {
    xanders_wake_drafts_after_a_save_during_a_wrath(true);
}

fn xanders_wake_drafts_after_a_save_during_a_wrath(copied: bool) {
    let db = battlefield_spellbook_database();
    let mut game = scenario(Phase::PreCombatMain, db);
    let owner = if copied { P1 } else { P0 };
    let wake = game.add_real_card(owner, "Xander's Wake", Zone::Battlefield, db);
    let copy = game.add_real_card(P0, "Copy Enchantment", Zone::Hand, db);
    let wrath = game.add_real_card(P0, "Wrath of God", Zone::Hand, db);
    game.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    game.add_real_card(P0, "Kalitas, Traitor of Ghet", Zone::Battlefield, db);
    game.add_real_card(P0, "Leyline of the Void", Zone::Battlefield, db);
    game.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    for land in ["Island", "Plains"] {
        for _ in 0..4 {
            game.add_real_card(P0, land, Zone::Battlefield, db);
        }
    }
    let mut live = build(game, db);
    let book = live.state().objects[&wake].spellbook.clone();
    let expected = if copied {
        live.cast(copy).commit();
        live.pass_both_players();
        choose_copy(&mut live, copy, wake);
        copy
    } else {
        wake
    };
    live.cast(wrath).commit();
    live.pass_both_players();
    assert!(
        matches!(
            live.state().waiting_for,
            WaitingFor::ReplacementChoice { player: P1, .. }
        ),
        "{:?}",
        live.state().waiting_for
    );

    let saves = [
        ("current save", current_save(&live)),
        ("older save", older_save(&live)),
    ];
    let restored = saves.map(|(branch, save)| (branch, restore_with_card_db(save).unwrap()));
    for (branch, mut runner) in [("live", live)].into_iter().chain(restored) {
        runner
            .act(GameAction::ChooseReplacement { index: 0 })
            .unwrap();
        drive_until(&mut runner, |state| at_draft(state) || settled(state));
        assert!(
            at_draft(runner.state()),
            "{branch}: Xander's Wake must offer a draft, got {:?}",
            runner.state().waiting_for
        );
        let (player, source, options) = pending_draft(runner.state());
        assert_eq!((player, source), (P0, expected), "{branch}");
        assert_eq!(options.len(), 3, "{branch}");
        assert!(options.iter().all(|card| book.contains(card)), "{branch}");
    }
}

/// The copied card of this older save can't be identified, so its book stays missing. The trigger
/// that fires after the load drafts nothing. A save made while it waits must still load.
#[test]
fn a_save_with_the_trigger_of_an_unrecovered_copy_loads() {
    let db = std::sync::Arc::new(CardDatabase::from_integration_fixture_cached().unwrap());
    let restore = |save| {
        try_restore_spellbook_game(save, &db, |state| {
            engine::game::install_card_db(state, std::sync::Arc::clone(&db));
        })
        .unwrap_or_else(|error| panic!("{error}"))
    };
    let mut game = scenario(Phase::PreCombatMain, &db);
    let bears = game.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, &db);
    let arms = game.add_real_card(P1, "Arms Scavenger", Zone::Battlefield, &db);
    let polymorph = game.add_real_card(P0, "True Polymorph", Zone::Hand, &db);
    for _ in 0..6 {
        game.add_real_card(P0, "Island", Zone::Battlefield, &db);
    }
    let mut runner = build(game, &db);
    runner
        .cast(polymorph)
        .target_objects(&[bears, arms])
        .resolve();
    assert_eq!(runner.state().objects[&bears].name, "Arms Scavenger");

    fn forget_copied_card(value: &mut Value) -> usize {
        match value {
            Value::Object(fields) => {
                let mut found = 0;
                if fields.get("type").and_then(Value::as_str) == Some("CopyValues") {
                    fields.insert("printed_ref".to_string(), Value::Null);
                    let values = fields["values"].as_object_mut().unwrap();
                    assert!(values.remove("trigger_printed_origins").is_some());
                    found = 1;
                }
                found + fields.values_mut().map(forget_copied_card).sum::<usize>()
            }
            Value::Array(items) => items.iter_mut().map(forget_copied_card).sum(),
            _ => 0,
        }
    }
    let mut legacy =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    strip_new_spellbook_keys(&mut legacy);
    // The save holds the copy effect in more than one place.
    assert!(forget_copied_card(&mut legacy) > 0);
    let mut runner = restore(legacy);
    assert_eq!(draft_lists(runner.state(), bears), [Some(Vec::new())]);

    // P1's Arms Scavenger still drafts in P1's upkeep.
    drive_until(&mut runner, at_draft);
    let (player, source, options) = pending_draft(runner.state());
    assert_eq!((player, source), (P1, arms));
    submit(&mut runner, &options[0]);
    drive_until(&mut runner, |state| {
        state.active_player == P0 && state.phase == Phase::Upkeep && !state.stack.is_empty()
    });
    assert_only_draft_trigger(runner.state(), bears);

    let save = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let mut restored = restore(save);
    assert_only_draft_trigger(restored.state(), bears);
    let log = drive_until(&mut restored, settled);
    assert!(!log
        .events
        .iter()
        .any(|event| matches!(event, GameEvent::ObjectConjured { .. })));
}

/// An older save with a waiting trigger of a copy loads only if the card that the save names prints
/// that trigger. The refusal names the card. A current save has the list and never needs the proof.
#[test]
fn sculpting_steel_legacy_spellbook_refuses_copied_draft_without_saved_face() {
    let db = std::sync::Arc::new(CardDatabase::from_integration_fixture_cached().unwrap());
    let (runner, steel, _) = key_copy_leaves_with_pending_draft(&db, "Disenchant");
    let restore = |save| {
        try_restore_spellbook_game(save, &db, |state| {
            engine::game::install_card_db(state, std::sync::Arc::clone(&db));
        })
    };
    let save_with = |face: Option<Value>, destination: Zone| {
        let mut state = runner.state().clone();
        let ability = state.stack.back_mut().unwrap().ability_mut().unwrap();
        let Effect::DraftFromSpellbook {
            destination: saved_destination,
            ..
        } = &mut ability.effect
        else {
            panic!("expected Key's draft instruction");
        };
        *saved_destination = destination;
        let mut save = serde_json::to_value(PersistedGameState::capture(state)).unwrap();
        if let Some(face) = face {
            rename_face(&mut save["state"]["stack"], KEY, &face);
        }
        save
    };

    let mut unknown = printed_ref_from_face(db.get_face_by_name(KEY).unwrap()).unwrap();
    unknown.face_name.push_str(" (unknown)");
    let unknown = serde_json::to_value(unknown).unwrap();
    let other = printed_ref_from_face(db.get_face_by_name("Arms Scavenger").unwrap()).unwrap();
    let other = serde_json::to_value(other).unwrap();
    for (case, save) in [
        ("unknown card", save_with(Some(unknown), Zone::Hand)),
        (
            "card without this trigger",
            save_with(Some(other), Zone::Hand),
        ),
        ("different draft instruction", save_with(None, Zone::Exile)),
    ] {
        let current = restore(save.clone()).unwrap_or_else(|error| panic!("{case}: {error}"));
        assert_only_draft_trigger(current.state(), steel);

        let mut legacy = save;
        strip_new_spellbook_keys(&mut legacy);
        let error = restore(legacy)
            .err()
            .unwrap_or_else(|| panic!("{case}: an unproven copied draft must not resume"));
        assert!(
            matches!(
                &error,
                PersistedRestoreError::RehydrationFailed(message)
                    if message == "RESTORE_INCOMPATIBLE_SPELLBOOK_LIST: the spellbook of Key to the Archive can't be determined \
                        from this older save, so the game can't be loaded"
            ),
            "{case}: {error}"
        );
    }
}

/// A save written by the released v0.148.0: Sculpting Steel entered as Key to the Archive, Planar
/// Incision returned it as another Key, and both draft triggers wait on the stack without a
/// stored list. The test also marks this same file as versions 28 and 29: the load goes by the
/// missing list, not by the version.
#[test]
fn a_v0_148_0_save_with_two_waiting_key_triggers_drafts_then_discards_twice() {
    for version in [26, 28, 29] {
        two_waiting_key_triggers_draft_then_discard_twice(version);
    }
}

fn two_waiting_key_triggers_draft_then_discard_twice(version: u64) {
    use std::io::Read;

    let db = std::sync::Arc::new(CardDatabase::from_integration_fixture_cached().unwrap());
    let book = db.get_face_by_name(KEY).unwrap().metadata.spellbook.clone();
    let book: Vec<&str> = book.iter().map(String::as_str).collect();
    let mut save = String::new();
    flate2::read::GzDecoder::new(
        &include_bytes!("../fixtures/legacy_saves/v0_148_0/two_copied_key_drafts.json.gz")[..],
    )
    .read_to_string(&mut save)
    .unwrap();
    let mut save: Value = serde_json::from_str(&save).unwrap();
    let written = &mut save["state"]["resolution_state_version"];
    assert_eq!(*written, 26);
    *written = version.into();
    let mut restored = try_restore_spellbook_game(save, &db, |state| {
        engine::game::install_card_db(state, std::sync::Arc::clone(&db));
    })
    .unwrap();
    let steel = restored.state().stack[0].source_id;
    assert_eq!(restored.state().objects[&steel].base_name, STEEL);
    assert_eq!(restored.state().stack.len(), 2);
    let [filler] = restored.state().players[0]
        .hand
        .iter()
        .copied()
        .collect::<Vec<_>>()[..]
    else {
        panic!("P0 has one card in hand");
    };
    let first_pick = finish_key_draft(&mut restored, steel, filler, &book, "first trigger");
    finish_key_draft(&mut restored, steel, first_pick, &book, "second trigger");
}

/// CR 707.2: Clone as Emmara, in a save from before `SpellbookSelection`, with the trigger
/// waiting. The load finds Emmara's list and keeps the saved choice from the whole list.
#[test]
fn a_clone_of_emmara_from_the_oldest_saves_offers_her_whole_spellbook() {
    let db = battlefield_spellbook_database();
    let mut game = scenario(Phase::PreCombatMain, db);
    let emmara = game.add_real_card(P1, EMMARA, Zone::Battlefield, db);
    let clone = game.add_real_card(P0, "Clone", Zone::Hand, db);
    for _ in 0..4 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    runner.cast(clone).commit();
    runner.pass_both_players();
    choose_copy(&mut runner, clone, emmara);
    assert_only_draft_trigger(runner.state(), clone);

    let mut save = older_save(&runner);
    write_drafts_as_not_random(&mut save);
    let mut restored = restore_spellbook_game(save, db);
    restored.pass_both_players();
    let (player, source, options) = pending_draft(restored.state());
    assert_eq!((player, source), (P0, clone));
    assert_eq!(
        options,
        db.get_face_by_name(EMMARA).unwrap().metadata.spellbook
    );
}

const EMMARA: &str = "Emmara, Voice of the Conclave";

/// CR 707.9a: the triggers of Emmara and of Eumidian Lifeseed have the same text and different
/// lists. An Emmara that becomes a copy of Lifeseed and keeps her other abilities has both, and so
/// does Sculpting Steel copying that Emmara. An older save proves each by its own card.
///
/// The copy effect on Emmara is synthetic: no printed card makes her a copy that keeps her other
/// abilities. The nearest is Sakashima of a Thousand Faces, which "has Sakashima's other
/// abilities" but no spellbook. The test needs two triggers with equal text and different lists on
/// one permanent, so that restoring by text alone would mix the lists up.
#[test]
fn two_triggers_with_the_same_text_keep_their_own_spellbooks() {
    let db = battlefield_spellbook_database();
    let mut game = scenario(Phase::PreCombatMain, db);
    let emmara = game.add_real_card(P1, EMMARA, Zone::Battlefield, db);
    let lifeseed = game.add_real_card(P1, "Eumidian Lifeseed", Zone::Battlefield, db);
    let steel = game.add_real_card(P0, STEEL, Zone::Hand, db);
    for _ in 0..3 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    let state = runner.state_mut();
    let (values, display) = {
        let object = &state.objects[&lifeseed];
        (intrinsic_copiable_values(object), object.display_identity())
    };
    state.add_transient_continuous_effect(
        emmara,
        P1,
        Duration::Permanent,
        TargetFilter::SpecificObject { id: emmara },
        vec![
            ContinuousModification::CopyValues {
                values: Box::new(values),
                display,
            },
            ContinuousModification::RetainAllOtherAbilitiesFromSource,
        ],
        None,
    );
    evaluate_layers(state);
    let spellbooks: HashSet<_> = [EMMARA, "Eumidian Lifeseed"]
        .map(|name| {
            Some(
                db.get_face_by_name(name)
                    .unwrap()
                    .metadata
                    .spellbook
                    .clone(),
            )
        })
        .into();
    let lists = draft_lists(runner.state(), emmara);
    assert_eq!(lists.len(), 2);
    assert_eq!(HashSet::from_iter(lists), spellbooks);

    runner.cast(steel).commit();
    runner.pass_both_players();
    choose_copy(&mut runner, steel, emmara);
    drive_until(&mut runner, |state| state.stack.len() == 2);
    let current =
        serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    for (branch, save) in [("current", current), ("older", older_save(&runner))] {
        let restored = restore_spellbook_game(save, db);
        let waiting: HashSet<_> = restored
            .state()
            .stack
            .iter()
            .map(|entry| match &entry.ability().unwrap().effect {
                Effect::DraftFromSpellbook { book, .. } => book.as_deref().cloned(),
                other => panic!("{branch}: unexpected effect {other:?}"),
            })
            .collect();
        assert_eq!(waiting, spellbooks, "{branch}");
    }
}

/// An older save made while Mirrorweave has Arms Scavenger be a Grizzly Bears. The load does not
/// refresh Arms Scavenger's own abilities then, and a later token copy of it still drafts.
#[test]
fn an_arms_scavenger_saved_as_another_creature_passes_its_list_to_a_later_token() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut game = scenario(Phase::PreCombatMain, db);
    let arms = game.add_real_card(P0, "Arms Scavenger", Zone::Battlefield, db);
    let bears = game.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let mirrorweave = game.add_real_card(P0, "Mirrorweave", Zone::Hand, db);
    let mythos = game.add_real_card(P0, "Mythos of Illuna", Zone::Hand, db);
    for _ in 0..4 {
        game.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    runner.cast(mirrorweave).target_object(bears).resolve();
    assert_eq!(runner.state().objects[&arms].name, "Grizzly Bears");

    let mut runner = restore_spellbook_game(older_save(&runner), db);
    assert_eq!(runner.state().objects[&arms].name, "Grizzly Bears");
    assert_real_spellbook(&runner, arms, &ARMS_SCAVENGER_SPELLBOOK);
    drive_until(&mut runner, at_draft);
    let (player, source, options) = pending_draft(runner.state());
    assert_eq!((player, source), (P0, arms));
    assert_three_card_offer(&options, &ARMS_SCAVENGER_SPELLBOOK);
    submit(&mut runner, &options[0]);
    drive_until(&mut runner, |state| {
        state.phase == Phase::PreCombatMain && settled(state)
    });

    runner.cast(mythos).target_object(arms).resolve();
    let [token] = runner.state().last_created_token_ids[..] else {
        panic!("Mythos of Illuna creates one token");
    };
    let mut sources = HashSet::new();
    for _ in 0..2 {
        drive_until(&mut runner, at_draft);
        let (_, source, options) = pending_draft(runner.state());
        assert_three_card_offer(&options, &ARMS_SCAVENGER_SPELLBOOK);
        submit(&mut runner, &options[0]);
        sources.insert(source);
    }
    assert_eq!(sources, HashSet::from([arms, token]));
}

/// A deck entry carries its own card face, here one without lists, of a card the database lacks.
/// Sculpting Steel copying that Key still drafts, and the game loads with the trigger waiting.
#[test]
fn a_copy_of_a_card_the_database_lacks_drafts_after_a_load() {
    let full =
        shared_card_db().expect("spellbook draft tests require the integration card database");
    let key_face = full.get_face_by_name(KEY).unwrap();
    let book: Vec<&str> = key_face
        .metadata
        .spellbook
        .iter()
        .map(String::as_str)
        .collect();
    let names = book
        .iter()
        .copied()
        .chain(["Forest", "Island", "Mountain", STEEL, "Grizzly Bears"])
        .map(str::to_string)
        .collect();
    let db =
        std::sync::Arc::new(CardDatabase::from_json_str(&full.export_subset_json(&names)).unwrap());
    assert!(db.get_face_by_name(KEY).is_none());
    let mut inline = serde_json::to_value(key_face).unwrap();
    strip_new_spellbook_keys(&mut inline);

    let mut game = scenario(Phase::PreCombatMain, &db);
    let steel = game.add_real_card(P0, STEEL, Zone::Hand, &db);
    let filler = game.add_real_card(P0, "Grizzly Bears", Zone::Hand, &db);
    for _ in 0..3 {
        game.add_real_card(P0, "Island", Zone::Battlefield, &db);
    }
    let mut runner = build(game, &db);
    let state = runner.state_mut();
    let key = engine::game::deck_loading::create_object_from_card_face(
        state,
        &serde_json::from_value(inline).unwrap(),
        P1,
    );
    engine::game::zones::move_to_zone(state, key, Zone::Battlefield, &mut Vec::new());
    runner.cast(steel).commit();
    runner.pass_both_players();
    choose_copy(&mut runner, steel, key);
    assert_only_draft_trigger(runner.state(), steel);

    let save = serde_json::to_value(PersistedGameState::capture(runner.state().clone())).unwrap();
    let mut restored = try_restore_spellbook_game(save, &db, |state| {
        engine::game::install_card_db(state, std::sync::Arc::clone(&db));
    })
    .unwrap();
    let drafted = finish_key_draft(&mut restored, steel, filler, &book, "inline Key");
    // The database lacks Key, so only the lists on the instructions lead the load to this face.
    let drafted = &restored.state().objects[&drafted];
    let face = full.get_face_by_name(&drafted.name).unwrap();
    assert_eq!(drafted.base_card_types, face.card_type);
    assert_eq!(drafted.base_mana_cost, face.mana_cost);
    assert_eq!(drafted.base_abilities.as_slice(), face.abilities);
}

/// CR 602.1: Agatha's Soul Cauldron gives an Arms Scavenger token Oyaminartok's ability, which
/// drafts from Oyaminartok's spellbook and not from the token's own.
#[test]
fn soul_cauldrons_oyaminartok_ability_on_an_arms_scavenger_token_uses_oyaminartoks_list() {
    const BEAR: &str = "Oyaminartok, Polar Werebear";
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let book = &db.get_face_by_name(BEAR).unwrap().metadata.spellbook;
    let book: Vec<&str> = book.iter().map(String::as_str).collect();
    let mut game = scenario(Phase::PreCombatMain, db);
    let cauldron = game.add_real_card(P0, "Agatha's Soul Cauldron", Zone::Battlefield, db);
    let bear = game.add_real_card(P0, BEAR, Zone::Exile, db);
    let arms = game.add_real_card(P0, "Arms Scavenger", Zone::Battlefield, db);
    let goose = game.add_real_card(P0, GOOSE, Zone::Hand, db);
    let quasiduplicate = game.add_real_card(P0, "Quasiduplicate", Zone::Hand, db);
    for land in ["Forest", "Island", "Island", "Island", "Island"] {
        game.add_real_card(P0, land, Zone::Battlefield, db);
    }
    let mut runner = build(game, db);
    runner.cast(goose).resolve();
    runner.cast(quasiduplicate).target_object(arms).resolve();
    let [token] = runner.state().last_created_token_ids[..] else {
        panic!("Quasiduplicate creates one token");
    };
    let state = runner.state_mut();
    state.exile_links.push(ExileLink {
        exiled_id: bear,
        source_id: cauldron,
        kind: ExileLinkKind::TrackedBySource,
        supplier: None,
    });
    state
        .objects
        .get_mut(&token)
        .unwrap()
        .counters_mut(Reader::Outside)
        .insert(CounterType::Plus1Plus1, 1);
    evaluate_layers(state);

    let ability_index = runner.state().objects[&token]
        .abilities
        .iter()
        .position(|ability| matches!(ability.effect.as_ref(), Effect::DraftFromSpellbook { .. }))
        .expect("the token has Oyaminartok's ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: token,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    let WaitingFor::PayCost {
        kind: PayCostKind::Sacrifice,
        choices,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the Food cost, got {:?}",
            runner.state().waiting_for
        );
    };
    let food = choices[0];
    runner
        .act(GameAction::SelectCards { cards: vec![food] })
        .unwrap();
    if matches!(runner.state().waiting_for, WaitingFor::ManaPayment { .. }) {
        runner.act(GameAction::PassPriority).unwrap();
    }
    drive_until(&mut runner, at_draft);
    let (player, source, options) = pending_draft(runner.state());
    assert_eq!((player, source), (P0, token));
    assert_three_card_offer(&options, &book);
}

/// R6 + R7: Arms Scavenger drafts into hand, the exile instruction moves the
/// drafted card from hand to exile (CR 608.2c + CR 701.13a), and "that card"
/// is the card in exile (CR 400.7j), playable until end of turn (CR 611.2a).
#[test]
fn arms_scavenger_drafts_into_hand_then_exiles_it_with_a_play_grant() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let (mut runner, arms) = arms_upkeep_draft(db, &[]);
    let (_, _, options) = pending_draft(runner.state());
    let events = submit(&mut runner, &options[0]);

    let state = runner.state();
    let drafted = object_named(state, &options[0]);
    assert_exiled_from_hand(&events, drafted);
    assert_eq!(state.objects[&drafted].zone, Zone::Exile);
    assert!(!state.players[0].hand.contains(&drafted));
    assert_single_grant(state, drafted, CardPlayMode::Play, arms);
    assert!(settled(state), "{:?}", state.waiting_for);
}

/// R8: a printed observer of cards put into exile (The War Doctor) sees the
/// drafted card's hand-to-exile move.
#[test]
fn the_war_doctor_counts_the_drafted_cards_exile() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let (mut runner, _) = arms_upkeep_draft(db, &["The War Doctor"]);
    let doctor = object_named(runner.state(), "The War Doctor");
    assert!(
        runner.state().objects[&doctor]
            .trigger_definitions
            .iter_unchecked()
            .any(|entry| entry.definition.mode == TriggerMode::ChangesZone
                && entry.definition.destination == Some(Zone::Exile)),
        "reach-guard: The War Doctor observes cards put into exile"
    );
    let (_, _, options) = pending_draft(runner.state());
    submit(&mut runner, &options[0]);
    drive_until(&mut runner, settled);
    assert_eq!(
        runner.state().objects[&doctor]
            .counters(Reader::Outside)
            .get(&CounterType::Time)
            .copied()
            .unwrap_or(0),
        1,
        "the drafted card was put into exile from hand"
    );
}

/// R9: Kayla's Kindling (" and exile it") takes the same literal
/// decomposition, with a cast grant.
#[test]
fn kaylas_kindling_drafts_into_hand_then_exiles_it_with_a_cast_grant() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut scenario = scenario(Phase::Untap, db);
    let kayla = scenario.add_real_card(P0, "Kayla's Kindling", Zone::Battlefield, db);
    let mut runner = build(scenario, db);
    assert_real_spellbook(&runner, kayla, &KAYLAS_KINDLING_SPELLBOOK);
    runner.advance_to_upkeep();
    drive_until(&mut runner, at_draft);
    let (_, source, options) = pending_draft(runner.state());
    assert_eq!(source, kayla);
    assert_three_card_offer(&options, &KAYLAS_KINDLING_SPELLBOOK);

    let events = submit(&mut runner, &options[0]);
    let state = runner.state();
    let drafted = object_named(state, &options[0]);
    assert_exiled_from_hand(&events, drafted);
    assert_eq!(state.objects[&drafted].zone, Zone::Exile);
    assert_single_grant(state, drafted, CardPlayMode::Cast, kayla);
}

/// R10: Tibalt's first +1 end to end — loyalty (CR 606.4), the {R}{R}
/// (CR 106.4; a loyalty ability is not a mana ability, CR 605.1a), the draft,
/// and casting the drafted card from exile with that mana. Activated at
/// sorcery speed in P0's main phase (CR 606.3).
#[test]
fn tibalt_plus_one_drafts_exiles_and_casts_the_card() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut scenario = scenario(Phase::PreCombatMain, db);
    let tibalt = scenario.add_real_card(P0, "Tibalt, Wicked Tormentor", Zone::Battlefield, db);
    let mut runner = build(scenario, db);
    assert_real_spellbook(&runner, tibalt, &TIBALT_WICKED_TORMENTOR_SPELLBOOK);
    assert_eq!(
        runner.state().objects[&tibalt].loyalty(Reader::Outside),
        Some(3)
    );

    let outcome = runner.activate(tibalt, 0).resolve();
    assert!(
        matches!(
            outcome.final_waiting_for(),
            WaitingFor::SpellbookDraft { .. }
        ),
        "the +1 halts at the draft, got {:?}",
        outcome.final_waiting_for()
    );
    let (_, source, options) = pending_draft(runner.state());
    assert_eq!(source, tibalt);
    assert_three_card_offer(&options, &TIBALT_WICKED_TORMENTOR_SPELLBOOK);
    // Reach-guard (deterministic under SEED): the offer holds a card the {R}{R}
    // can cast on this creature-less board.
    let pick = options
        .iter()
        .find(|name| TIBALT_RR_CASTABLE.contains(&name.as_str()))
        .unwrap_or_else(|| panic!("SEED must offer a castable card: {options:?}"))
        .clone();

    let events = submit(&mut runner, &pick);
    let state = runner.state();
    assert!(settled(state), "{:?}", state.waiting_for);
    assert_eq!(
        state.objects[&tibalt].loyalty(Reader::Outside),
        Some(4),
        "CR 606.4: +1 loyalty"
    );
    assert_eq!(
        state.players[0].mana_pool.count_color(ManaType::Red),
        2,
        "the +1 added {{R}}{{R}}"
    );
    let drafted = object_named(state, &pick);
    assert_exiled_from_hand(&events, drafted);
    assert_single_grant(state, drafted, CardPlayMode::Cast, tibalt);

    let cast = runner.cast(drafted).resolve();
    assert_eq!(
        cast.zone_of(drafted),
        Zone::Battlefield,
        "the drafted card is cast from exile and resolves"
    );
}

/// R11: a later resolution's grant cannot reach an earlier pick. Pick A's
/// grant ends at cleanup (CR 514.2); next upkeep's grant names only pick B.
#[test]
fn a_later_draft_does_not_regrant_an_earlier_pick() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let (mut runner, arms) = arms_upkeep_draft(db, &[]);
    let first_turn = runner.state().turn_number;
    let (_, _, first_offer) = pending_draft(runner.state());
    submit(&mut runner, &first_offer[0]);
    let pick_a = object_named(runner.state(), &first_offer[0]);
    assert_single_grant(runner.state(), pick_a, CardPlayMode::Play, arms);

    drive_until(&mut runner, |state| state.active_player == P1);
    assert!(
        exile_grants(runner.state(), pick_a).is_empty(),
        "CR 514.2: pick A's until-end-of-turn grant ended at cleanup"
    );

    drive_until(&mut runner, at_draft);
    assert_eq!(runner.state().active_player, P0);
    assert!(runner.state().turn_number > first_turn);
    let (_, source, second_offer) = pending_draft(runner.state());
    assert_eq!(source, arms);
    // Choose a card other than A's name so the two picks are distinct objects
    // by name (the offers sample independently).
    let pick_name = second_offer
        .iter()
        .find(|name| **name != first_offer[0])
        .expect("a three-card offer holds a card other than pick A")
        .clone();
    submit(&mut runner, &pick_name);
    let state = runner.state();
    let pick_b = object_named(state, &pick_name);
    assert_single_grant(state, pick_b, CardPlayMode::Play, arms);
    assert_eq!(
        state.objects[&pick_a].zone,
        Zone::Exile,
        "pick A is still in exile"
    );
    assert!(
        exile_grants(state, pick_a).is_empty(),
        "this resolution's grant names only its own pick"
    );
}

/// R12: two printed sources in one upkeep — each grant binds only its own
/// source's pick. The two triggers differ, so P0 orders them (CR 603.3b).
#[test]
fn two_sources_in_one_upkeep_each_grant_only_their_own_pick() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut scenario = scenario(Phase::Untap, db);
    let arms = scenario.add_real_card(P0, "Arms Scavenger", Zone::Battlefield, db);
    let kayla = scenario.add_real_card(P0, "Kayla's Kindling", Zone::Battlefield, db);
    let mut runner = build(scenario, db);
    assert_real_spellbook(&runner, arms, &ARMS_SCAVENGER_SPELLBOOK);
    assert_real_spellbook(&runner, kayla, &KAYLAS_KINDLING_SPELLBOOK);
    runner.advance_to_upkeep();

    let mut order_prompts = 0;
    let mut picks: HashMap<ObjectId, ObjectId> = HashMap::new();
    for _ in 0..2 {
        order_prompts += drive_until(&mut runner, at_draft).order_prompts;
        let (_, source, options) = pending_draft(runner.state());
        let book: &[&str] = if source == arms {
            &ARMS_SCAVENGER_SPELLBOOK
        } else {
            assert_eq!(source, kayla);
            &KAYLAS_KINDLING_SPELLBOOK
        };
        assert_three_card_offer(&options, book);
        submit(&mut runner, &options[0]);
        picks.insert(source, object_named(runner.state(), &options[0]));
    }
    drive_until(&mut runner, settled);
    assert!(
        order_prompts >= 1,
        "reach-guard: P0 ordered the two upkeep triggers"
    );

    let state = runner.state();
    assert_single_grant(state, picks[&arms], CardPlayMode::Play, arms);
    assert_single_grant(state, picks[&kayla], CardPlayMode::Cast, kayla);
}

/// R13: "then exile it" reaches only what its own draft delivered — never an
/// object an earlier instruction created, nor an earlier resolution's pick.
///
/// CR 707.2 + CR 201.5: Quasiduplicate's token copy has Arms Scavenger's
/// draft ability and uses its own copy of the spellbook. CR 704.5g: Shock
/// removes the original so only the copy triggers next upkeep.
#[test]
fn arms_scavenger_copy_drafts_and_grants_only_its_own_pick() {
    let db = shared_card_db().expect("spellbook draft tests require the integration card database");
    let mut scenario = scenario(Phase::Untap, db);
    let arms = scenario.add_real_card(P0, "Arms Scavenger", Zone::Battlefield, db);
    for _ in 0..3 {
        scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    }
    scenario.add_real_card(P0, "Mountain", Zone::Battlefield, db);
    let quasiduplicate = scenario.add_real_card(P0, "Quasiduplicate", Zone::Hand, db);
    let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, db);
    let mut runner = build(scenario, db);
    assert_real_spellbook(&runner, arms, &ARMS_SCAVENGER_SPELLBOOK);

    // Turn N: Arms drafts pick A.
    runner.advance_to_upkeep();
    drive_until(&mut runner, at_draft);
    let first_turn = runner.state().turn_number;
    let (_, _, offer) = pending_draft(runner.state());
    submit(&mut runner, &offer[0]);
    let pick_a = object_named(runner.state(), &offer[0]);
    assert_single_grant(runner.state(), pick_a, CardPlayMode::Play, arms);

    // Main phase: copy Arms, then Shock the original.
    drive_until(&mut runner, |state| {
        state.phase == Phase::PreCombatMain && settled(state)
    });
    runner.cast(quasiduplicate).target_object(arms).resolve();
    let token = runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| {
            let object = &runner.state().objects[id];
            object.is_token && object.name == "Arms Scavenger"
        })
        .expect("Quasiduplicate creates a token copy of Arms Scavenger");
    runner
        .cast(shock)
        .target_object(arms)
        .resolve()
        .assert_zone(&[arms], Zone::Graveyard);

    // Advance through P1's turn to P0's next upkeep, the copy's trigger waiting.
    drive_until(&mut runner, |state| {
        state.active_player == P0
            && state.turn_number > first_turn
            && state.phase == Phase::Upkeep
            && !state.stack.is_empty()
    });

    assert_only_draft_trigger(runner.state(), token);
    // The hazard is live: the copy is still the last created token.
    assert_eq!(runner.state().last_created_token_ids, vec![token]);

    let permissions_before: HashMap<ObjectId, Vec<CastingPermission>> = runner
        .state()
        .objects
        .values()
        .map(|object| (object.id, object.casting_permissions.clone()))
        .collect();
    let mut upkeep = drive_until(&mut runner, |state| at_draft(state) || settled(state));
    let (player, source, options) = pending_draft(runner.state());
    assert_eq!((player, source), (P0, token));
    assert_three_card_offer(&options, &ARMS_SCAVENGER_SPELLBOOK);
    assert_real_spellbook(&runner, token, &ARMS_SCAVENGER_SPELLBOOK);
    upkeep.events.extend(submit(&mut runner, &options[0]));
    assert!(settled(runner.state()));

    // The picked card is a newly conjured object, even if an earlier draft
    // happened to choose a card of the same name.
    let mut conjured = upkeep.events.iter().filter_map(|event| match event {
        GameEvent::ObjectConjured {
            object_id, name, ..
        } => Some((*object_id, name)),
        _ => None,
    });
    let (pick_b, name) = conjured
        .next()
        .expect("the token's draft must conjure the selected card");
    assert_eq!(name, &options[0]);
    assert!(
        conjured.next().is_none(),
        "only the token's pick was conjured"
    );
    assert!(!permissions_before.contains_key(&pick_b));
    assert_eq!(runner.state().objects[&pick_b].zone, Zone::Exile);
    assert_exiled_from_hand(&upkeep.events, pick_b);
    assert_single_grant(runner.state(), pick_b, CardPlayMode::Play, token);

    // A successful draft submits a Conjure, not the empty-book draft receipt.
    assert!(
        upkeep.events.iter().any(|event| matches!(
            event,
            GameEvent::EffectResolved {
                kind: EffectKind::Conjure,
                source_id,
                ..
            } if *source_id == token
        )),
        "the token's pick must have a successful Conjure receipt"
    );

    let state = runner.state();
    // (a) The copy is not exiled.
    assert_eq!(
        state.objects.get(&token).map(|object| object.zone),
        Some(Zone::Battlefield),
        "(a) the token copy stays on the battlefield"
    );
    // (b) No permission names the copy itself.
    assert!(
        state.objects[&token].casting_permissions.is_empty(),
        "(b) the token copy holds no casting permission"
    );
    // (c) The earlier pick is not re-granted.
    assert!(
        exile_grants(state, pick_a).is_empty(),
        "(c) pick A gets no grant from this resolution"
    );
    // (d) Nothing that existed before this upkeep moved to exile or gained a
    // permission.
    assert!(
        !upkeep.events.iter().any(|event| matches!(
            event,
            GameEvent::ZoneChanged { object_id, to: Zone::Exile, .. }
                if permissions_before.contains_key(object_id)
        )),
        "(d) no pre-upkeep object was exiled"
    );
    for (id, before) in &permissions_before {
        if let Some(object) = state.objects.get(id) {
            assert_eq!(
                &object.casting_permissions, before,
                "(d) {} gained no permission",
                object.name
            );
        }
    }
}

const BATTLEFIELD_SPELLBOOK_ATOMIC: &str = r#"[
{"name":"Drover of the Swine","type":"Creature — Human Warlock","types":["Creature"],"subtypes":["Human","Warlock"],"supertypes":[],"layout":"normal","text":"When Drover of the Swine enters, choose one —\n• Conjure a card of your choice from the Three Pigs spellbook onto the battlefield.\n• Return up to three target Boar creature cards with different names from your graveyard to the battlefield.","manaCost":"{2}{W}{B}{G}","manaValue":5.0,"colors":["B","G","W"],"colorIdentity":["B","G","W"],"keywords":["Conjure"],"power":"5","toughness":"5","relatedCards":{"spellbook":["First Little Pig","Second Little Pig","Third Little Pig"]},"identifiers":{"scryfallOracleId":"b46b282a-5cb1-4ef2-8a07-6af922cf09c2"},"legalities":{"historic":"Legal"}},
{"name":"First Little Pig","type":"Creature — Boar","types":["Creature"],"subtypes":["Boar"],"supertypes":[],"layout":"normal","text":"{1}{G/W}: Exile target artifact or enchantment. Activate only once.","manaCost":"{1}{G/W}","manaValue":2.0,"colors":["G","W"],"colorIdentity":["G","W"],"power":"2","toughness":"2","identifiers":{"scryfallOracleId":"ab711f51-71a8-4607-9e9b-aba2cb5d72b7"},"legalities":{"historic":"Legal"}},
{"name":"Second Little Pig","type":"Creature — Boar","types":["Creature"],"subtypes":["Boar"],"supertypes":[],"layout":"normal","text":"{2}{W/B}{W/B}: Second Little Pig perpetually becomes a Boar Spirit with base power and toughness 4/4 and gains flying. Activate only if Second Little Pig isn't a Spirit.","manaCost":"{1}{W/B}","manaValue":2.0,"colors":["B","W"],"colorIdentity":["B","W"],"power":"2","toughness":"3","identifiers":{"scryfallOracleId":"680cb2f5-8c1f-4129-a10d-4fcac83ca38c"},"legalities":{"historic":"Legal"}},
{"name":"Third Little Pig","type":"Creature — Boar","types":["Creature"],"subtypes":["Boar"],"supertypes":[],"layout":"normal","text":"Whenever you conjure one or more other cards, Third Little Pig perpetually gets +1/+1. This ability also triggers if Third Little Pig is in your graveyard.","manaCost":"{1}{B/G}","manaValue":2.0,"colors":["B","G"],"colorIdentity":["B","G"],"keywords":["Conjure"],"power":"2","toughness":"2","identifiers":{"scryfallOracleId":"9ed5d67f-f976-4a67-98ed-df91c640cd74"},"legalities":{"historic":"Legal"}},
{"name":"Xander's Wake","type":"Enchantment","types":["Enchantment"],"subtypes":[],"supertypes":[],"layout":"normal","text":"Whenever one or more creatures you control die, draft a card from Xander's Wake's spellbook. This ability triggers only once each turn.","manaCost":"{1}{B}","manaValue":2.0,"colors":["B"],"colorIdentity":["B"],"keywords":["Draft from a spellbook"],"relatedCards":{"spellbook":["Acquisitions Expert","Asylum Visitor","Blade Juggler","Bloodthirsty Aerialist","Boneclad Necromancer","Hoard Robber","Malakir Blood-Priest","Malakir Cullblade","Morbid Opportunist","Slaughter Specialist","Tavern Swindler","Thieves' Guild Enforcer","Tithebearer Giant","Vengeful Warchief","Yuan-Ti Fang-Blade"]},"identifiers":{"scryfallOracleId":"a085fea3-ea32-4c84-9276-eab164c03cc5"},"legalities":{"historic":"Legal"}},
{"name":"Mirror Image","type":"Creature — Shapeshifter","types":["Creature"],"subtypes":["Shapeshifter"],"supertypes":[],"layout":"normal","text":"You may have this creature enter as a copy of a creature you control.","manaCost":"{2}{U}","manaValue":3.0,"power":"0","toughness":"0","colors":["U"],"colorIdentity":["U"],"identifiers":{"scryfallOracleId":"7275fb8c-571a-4c4c-889a-829419332e51"},"legalities":{"historic":"Legal"}},
{"name":"Brood Astronomer","type":"Creature — Insect Scientist","types":["Creature"],"subtypes":["Insect","Scientist"],"supertypes":[],"layout":"normal","text":"When this creature enters, you may sacrifice a land. If you do, draft a card from the Planets Spellbook and put it onto the battlefield tapped.\n{T}: Add one mana of any color. If you control a Planet with twelve or more charge counters on it, add three mana of any one color instead.","manaCost":"{1}{G}","manaValue":2.0,"power":"2","toughness":"2","colors":["G"],"colorIdentity":["G"],"keywords":["Draft from a spellbook"],"relatedCards":{"spellbook":["Adagia, Windswept Bastion","Evendo, Waking Haven","Kavaron, Memorial World","Susur Secundi, Void Altar","Uthros, Titanic Godcore"]},"identifiers":{"scryfallOracleId":"7a56bdd4-f70e-4abf-9cb7-1624be3288ce"},"legalities":{"historic":"Legal"}},
{"name":"Garruk, Wrath of the Wilds","type":"Legendary Planeswalker — Garruk","types":["Planeswalker"],"subtypes":["Garruk"],"supertypes":["Legendary"],"layout":"normal","text":"[+1]: Choose a creature card in your hand. It perpetually gets +1/+1 and perpetually gains \"This spell costs {1} less to cast.\"\n[−1]: Draft a card from Garruk, Wrath of the Wilds's spellbook and put it onto the battlefield.\n[−6]: Until end of turn, creatures you control get +3/+3 and gain trample.","manaCost":"{2}{G}{G}","manaValue":4.0,"loyalty":"4","colors":["G"],"colorIdentity":["G"],"keywords":["Draft from a spellbook"],"relatedCards":{"spellbook":["Barkhide Troll","Dawntreader Elk","Dire Wolf Prowler","Ferocious Pup","Mosscoat Goriak","Murasa Rootgrazer","Nessian Hornbeetle","Pestilent Wolf","Scurrid Colony","Sylvan Brushstrider","Territorial Scythecat","Trufflesnout","Underdark Basilisk","Wary Okapi"]},"identifiers":{"scryfallOracleId":"5967ced4-fd2b-4434-8747-7335c2bec201"},"legalities":{"historic":"Legal"}},
{"name":"Blood Age Muster","type":"Enchantment","types":["Enchantment"],"subtypes":[],"supertypes":[],"layout":"normal","text":"Whenever one or more cards leave your graveyard, conjure a random card from Blood Age Muster's spellbook onto the battlefield. Its base power and toughness perpetually become 2/2. This ability triggers only once each turn.","manaCost":"{R}{W}","manaValue":2.0,"colors":["R","W"],"colorIdentity":["R","W"],"keywords":["Conjure"],"relatedCards":{"spellbook":["Blood Age General","Charging Strifeknight","Fuming Effigy","Pillardrop Warden","Spirit Mascot","Stonebinder's Familiar","Stonebound Mentor","Stone Docent","Stonerise Spirit","Summoned Dromedary"]},"identifiers":{"scryfallOracleId":"1d7c3f12-3c8f-4e54-beb2-481247a6a750"},"legalities":{"historic":"Legal"}},
{"name":"Adagia, Windswept Bastion","type":"Land — Planet","types":["Land"],"subtypes":["Planet"],"supertypes":[],"layout":"normal","text":"This land enters tapped.\n{T}: Add {W}.\nStation (Tap another creature you control: Put charge counters equal to its power on this Planet. Station only as a sorcery.)\n12+ | {3}{W}, {T}: Create a token that's a copy of target artifact or enchantment you control, except it's legendary. Activate only as a sorcery.","manaValue":0.0,"colors":[],"colorIdentity":["W"],"keywords":["Station"],"relatedCards":{"tokens":["3ae3c4af-2b85-5943-bab1-760e1b7da047"]},"identifiers":{"scryfallOracleId":"70d35dbd-1d91-4a2a-a643-6870d168f4f5"},"legalities":{"historic":"Legal"}},
{"name":"Kavaron, Memorial World","type":"Land — Planet","types":["Land"],"subtypes":["Planet"],"supertypes":[],"layout":"normal","text":"This land enters tapped.\n{T}: Add {R}.\nStation (Tap another creature you control: Put charge counters equal to its power on this Planet. Station only as a sorcery.)\n12+ | {1}{R}, {T}, Sacrifice a land: Create a 2/2 colorless Robot artifact creature token, then creatures you control get +1/+0 and gain haste until end of turn.","manaValue":0.0,"colors":[],"colorIdentity":["R"],"keywords":["Station"],"relatedCards":{"tokens":["100c8870-61aa-5c98-af92-dd7fbc63ce35"]},"identifiers":{"scryfallOracleId":"4fa826ca-d361-4391-ad0d-989ebcfa4a91"},"legalities":{"historic":"Legal"}},
{"name":"Susur Secundi, Void Altar","type":"Land — Planet","types":["Land"],"subtypes":["Planet"],"supertypes":[],"layout":"normal","text":"This land enters tapped.\n{T}: Add {B}.\nStation (Tap another creature you control: Put charge counters equal to its power on this Planet. Station only as a sorcery.)\n12+ | {1}{B}, {T}, Pay 2 life, Sacrifice a creature: Draw cards equal to the sacrificed creature's power. Activate only as a sorcery.","manaValue":0.0,"colors":[],"colorIdentity":["B"],"keywords":["Station"],"identifiers":{"scryfallOracleId":"50d6cadc-07e4-479e-90f4-e3a20f769bab"},"legalities":{"historic":"Legal"}},
{"name":"Blood Age General","type":"Creature — Spirit Warrior","types":["Creature"],"subtypes":["Spirit","Warrior"],"supertypes":[],"layout":"normal","text":"{T}: Attacking Spirits get +1/+0 until end of turn.","manaCost":"{1}{R}","manaValue":2.0,"power":"2","toughness":"2","colors":["R"],"colorIdentity":["R"],"identifiers":{"scryfallOracleId":"10ea73c8-7cf8-4a48-a0cc-072bb541880f"},"legalities":{"historic":"Legal"}},
{"name":"Charging Strifeknight","type":"Creature — Spirit Knight","types":["Creature"],"subtypes":["Spirit","Knight"],"supertypes":[],"layout":"normal","text":"Haste\n{T}, Discard a card: Draw a card.","manaCost":"{2}{R}","manaValue":3.0,"power":"3","toughness":"3","colors":["R"],"colorIdentity":["R"],"keywords":["Haste"],"identifiers":{"scryfallOracleId":"b0b9a7c1-f515-4627-a050-b595d6641611"},"legalities":{"historic":"Legal"}},
{"name":"Fuming Effigy","type":"Creature — Spirit","types":["Creature"],"subtypes":["Spirit"],"supertypes":[],"layout":"normal","text":"Whenever one or more cards leave your graveyard, this creature deals 1 damage to each opponent.","manaCost":"{3}{R}","manaValue":4.0,"power":"4","toughness":"3","colors":["R"],"colorIdentity":["R"],"identifiers":{"scryfallOracleId":"37d48f9b-0286-4c5b-b549-baccb473aea3"},"legalities":{"historic":"Legal"}},
{"name":"Pillardrop Warden","type":"Creature — Spirit Dwarf","types":["Creature"],"subtypes":["Spirit","Dwarf"],"supertypes":[],"layout":"normal","text":"Reach\n{2}, {T}, Sacrifice this creature: Return target instant or sorcery card from your graveyard to your hand. Activate only as a sorcery.","manaCost":"{3}{R}","manaValue":4.0,"power":"1","toughness":"5","colors":["R"],"colorIdentity":["R"],"keywords":["Reach"],"identifiers":{"scryfallOracleId":"6ee2a7ba-a676-4d05-b214-7db52e41afe7"},"legalities":{"historic":"Legal"}},
{"name":"Spirit Mascot","type":"Creature — Spirit Ox","types":["Creature"],"subtypes":["Spirit","Ox"],"supertypes":[],"layout":"normal","text":"Whenever one or more cards leave your graveyard, put a +1/+1 counter on this creature.","manaCost":"{R}{W}","manaValue":2.0,"power":"2","toughness":"2","colors":["R","W"],"colorIdentity":["R","W"],"identifiers":{"scryfallOracleId":"34c572b2-dccf-43d9-a9c4-846653ad22da"},"legalities":{"historic":"Legal"}},
{"name":"Stonebinder's Familiar","type":"Creature — Spirit Dog","types":["Creature"],"subtypes":["Spirit","Dog"],"supertypes":[],"layout":"normal","text":"Whenever one or more cards are put into exile during your turn, put a +1/+1 counter on this creature. This ability triggers only once each turn.","manaCost":"{W}","manaValue":1.0,"power":"1","toughness":"1","colors":["W"],"colorIdentity":["W"],"identifiers":{"scryfallOracleId":"87266dec-ac03-4f21-b235-67c14c3024db"},"legalities":{"historic":"Legal"}},
{"name":"Stone Docent","type":"Creature — Spirit Chimera","types":["Creature"],"subtypes":["Spirit","Chimera"],"supertypes":[],"layout":"normal","text":"{W}, Exile this card from your graveyard: You gain 2 life. Surveil 1. Activate only as a sorcery. (Look at the top card of your library. You may put it into your graveyard.)","manaCost":"{1}{W}","manaValue":2.0,"power":"3","toughness":"1","colors":["W"],"colorIdentity":["W"],"keywords":["Surveil"],"identifiers":{"scryfallOracleId":"dbb1690a-f6f5-459c-9d7f-cb6541fb6688"},"legalities":{"historic":"Legal"}},
{"name":"Stonerise Spirit","type":"Creature — Spirit Bird","types":["Creature"],"subtypes":["Spirit","Bird"],"supertypes":[],"layout":"normal","text":"Flying\n{4}, Exile a card from your graveyard: Target creature gains flying until end of turn.","manaCost":"{1}{W}","manaValue":2.0,"power":"1","toughness":"2","colors":["W"],"colorIdentity":["W"],"keywords":["Flying"],"identifiers":{"scryfallOracleId":"9fbab5bc-c651-46dc-89b6-0bcfeadb3891"},"legalities":{"historic":"Legal"}},
{"name":"Summoned Dromedary","type":"Creature — Spirit Camel","types":["Creature"],"subtypes":["Spirit","Camel"],"supertypes":[],"layout":"normal","text":"Vigilance\n{1}{W}: Return this card from your graveyard to your hand. Activate only as a sorcery.","manaCost":"{3}{W}","manaValue":4.0,"power":"4","toughness":"3","colors":["W"],"colorIdentity":["W"],"keywords":["Vigilance"],"identifiers":{"scryfallOracleId":"697b14c6-fe6a-4880-9cf2-b6602a52ca0b"},"legalities":{"historic":"Legal"}},
{"name":"Emmara, Voice of the Conclave","type":"Legendary Creature — Elf Cleric","types":["Creature"],"subtypes":["Elf","Cleric"],"supertypes":["Legendary"],"layout":"normal","text":"Convoke\nWhen Emmara, Voice of the Conclave enters, draft a card from Emmara, Voice of the Conclave's spellbook.","manaCost":"{1}{G}{W}","manaValue":3.0,"power":"2","toughness":"3","colors":["G","W"],"colorIdentity":["G","W"],"keywords":["Convoke","Draft from a spellbook"],"relatedCards":{"spellbook":["Ancient Imperiosaur","Conclave Tribunal","Knight-Errant of Eos","Loxodon Restorer","March of the Multitudes","Nissa's Expedition","Overwhelm","Triplicate Spirits","Venerated Loxodon"]},"identifiers":{"scryfallOracleId":"257191d7-6216-4353-bb34-0587c91bae2a"},"legalities":{"historic":"Legal"}},
{"name":"Eumidian Lifeseed","type":"Artifact","types":["Artifact"],"subtypes":[],"supertypes":[],"layout":"normal","text":"When this artifact enters, draft a card from Eumidian Lifeseed's spellbook.\n{T}: Add one mana of any color. Spend this mana only to activate abilities of land sources.","manaCost":"{G}","manaValue":1.0,"colors":["G"],"colorIdentity":["G"],"keywords":["Draft from a spellbook"],"relatedCards":{"spellbook":["Adagia, Windswept Bastion","Blast Zone","Cascading Cataracts","Contested War Zone","Deserted Temple","Dust Bowl","Evendo, Waking Haven","Kavaron, Memorial World","Mutavault","Nesting Grounds","Plaza of Heroes","Sunken Citadel","Susur Secundi, Void Altar","Terrain Generator","Uthros, Titanic Godcore"]},"identifiers":{"scryfallOracleId":"8b1a28aa-cb07-4fe0-976b-c8d267c1c56d"},"legalities":{"historic":"Legal"}}
]"#;
