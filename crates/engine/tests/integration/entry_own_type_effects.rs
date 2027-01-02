//! Another permanent's "enters" replacement reads the entering card as it would exist on the
//! battlefield (CR 614.12): the effects of the card's own static abilities apply, and for riot
//! or unleash that another permanent gives, so do other type effects and the player the card
//! enters under. Official rulings are quoted at each test.

use crate::support::shared_card_db;
use engine::game::filter::{
    battlefield_entry_projection_builds, reset_battlefield_entry_projection_builds,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zone_pipeline::{move_object_for_test, ZoneMoveRequest};
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const HELIOD: &str = "Heliod, Sun-Crowned";
/// A creature whose mana cost has one white symbol.
const LIONS: &str = "Savannah Lions";
const RIOT_SOURCES: [&str; 2] = ["Rhythm of the Wild", "Uncivil Unrest"];

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(player, name, zone, shared_card_db().expect("card fixture"))
}

/// P0's main phase, with enough mana.
fn table() -> GameScenario {
    table_from(GameScenario::new())
}

fn table_from(mut s: GameScenario) -> GameScenario {
    s.at_phase(Phase::PreCombatMain);
    let mana = [
        ManaType::White,
        ManaType::Blue,
        ManaType::Black,
        ManaType::Red,
        ManaType::Green,
        ManaType::Colorless,
    ]
    .into_iter()
    .flat_map(|kind| (0..12).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
    .collect();
    s.with_mana_pool(P0, mana);
    s
}

fn build(s: GameScenario) -> GameRunner {
    let mut r = s.build();
    r.state_mut().all_creature_types = ["Bear", "Dog", "Spider"].map(str::to_string).to_vec();
    r
}

/// Takes the +1/+1 counter at each riot or unleash choice, then returns the number of +1/+1
/// counters on `id`, which is on the battlefield.
fn counters(r: &mut GameRunner, id: ObjectId) -> u32 {
    while matches!(r.state().waiting_for, WaitingFor::ReplacementChoice { .. }) {
        r.act(GameAction::ChooseReplacement { index: 0 })
            .expect("take the counter");
        r.advance_until_stack_empty();
    }
    let state = r.state();
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "{:?}",
        state.waiting_for
    );
    assert_eq!(state.objects[&id].zone, Zone::Battlefield);
    state.objects[&id]
        .counters(Reader::Outside)
        .get(&CounterType::Plus1Plus1)
        .copied()
        .unwrap_or(0)
}

fn cast(r: &mut GameRunner, id: ObjectId) -> u32 {
    r.cast(id).resolve();
    counters(r, id)
}

/// Containment Priest: "if a creature card wasn't cast and is entering the battlefield as a
/// noncreature permanent (for example, Heliod, Sun-Crowned with insufficient devotion), it won't
/// be exiled." Heliod: "the mana symbols in its mana cost won't be counted", so the Priest's white
/// symbol and three others are not enough. Grist: "Once it enters the battlefield, it is no longer a creature".
#[test]
fn containment_priest_leaves_a_card_that_enters_as_a_noncreature() {
    for (name, lions, expected) in [
        (HELIOD, 0, Zone::Battlefield),
        (HELIOD, 3, Zone::Battlefield),
        (HELIOD, 4, Zone::Exile),
        ("Grist, the Hunger Tide", 0, Zone::Battlefield),
        ("Grizzly Bears", 0, Zone::Exile),
    ] {
        let mut s = table();
        for _ in 0..lions {
            card(&mut s, P0, LIONS, Zone::Battlefield);
        }
        card(&mut s, P0, "Containment Priest", Zone::Battlefield);
        let entrant = card(&mut s, P0, name, Zone::Graveyard);
        let reanimate = card(&mut s, P0, "Reanimate", Zone::Hand);
        let mut r = build(s);
        r.cast(reanimate).target_object(entrant).resolve();
        let zone = r.state().objects[&entrant].zone;
        assert_eq!(zone, expected, "{name}, {lions} Lions");
    }
}

/// Heliod: "your devotion to its color will determine whether any replacement effects that
/// affect creatures entering the battlefield apply to that God." Copy Enchantment entering as
/// Heliod has the same ability.
#[test]
fn renata_adds_a_counter_only_when_heliod_enters_as_a_creature() {
    for (lions, expected) in [(0, 0), (4, 0), (5, 1)] {
        let mut s = table();
        for _ in 0..lions {
            card(&mut s, P0, LIONS, Zone::Battlefield);
        }
        card(&mut s, P0, "Renata, Called to the Hunt", Zone::Battlefield);
        let heliod = card(&mut s, P0, HELIOD, Zone::Hand);
        let mut r = build(s);
        assert_eq!(cast(&mut r, heliod), expected, "{lions} Lions");
    }
    // The original Heliod adds one white symbol.
    for (lions, expected) in [(0, 0), (4, 1)] {
        let mut s = table();
        let heliod = card(&mut s, P0, HELIOD, Zone::Battlefield);
        for _ in 0..lions {
            card(&mut s, P0, LIONS, Zone::Battlefield);
        }
        card(&mut s, P0, "Renata, Called to the Hunt", Zone::Battlefield);
        let copy = card(&mut s, P0, "Copy Enchantment", Zone::Hand);
        let mut r = build(s);
        r.cast(copy).resolve();
        for answer in [
            GameAction::ChooseReplacement { index: 0 },
            GameAction::ChooseTarget {
                target: Some(TargetRef::Object(heliod)),
            },
            // The legend rule (CR 704.5j) leaves the copy.
            GameAction::ChooseLegend { keep: copy },
        ] {
            r.act(answer).expect("copy Heliod");
        }
        r.advance_until_stack_empty();
        let got = counters(&mut r, copy);
        assert_eq!(r.state().objects[&copy].name, HELIOD);
        assert_eq!(got, expected, "copy, {lions} Lions");
    }
}

/// Rhythm of the Wild: "A noncreature card that happens to be entering the battlefield as a
/// creature will have riot (for example, Rusted Relic while you control three other artifacts).
/// Similarly, a creature card entering the battlefield as a noncreature permanent won't".
#[test]
fn riot_reads_the_type_the_card_enters_with() {
    let nothing: &[&str] = &[];
    for (others, name, expected) in [
        (&["Ornithopter"; 2][..], "Rusted Relic", 0),
        (&["Ornithopter"; 3][..], "Rusted Relic", 1),
        (&[LIONS; 4][..], HELIOD, 0),
        (&[LIONS; 5][..], HELIOD, 1),
        (nothing, "Sol Ring", 0),
        (&["March of the Machines"][..], "Sol Ring", 1),
    ] {
        for source in RIOT_SOURCES {
            let mut s = table();
            for other in others {
                card(&mut s, P0, other, Zone::Battlefield);
            }
            card(&mut s, P0, source, Zone::Battlefield);
            let entrant = card(&mut s, P0, name, Zone::Hand);
            let mut r = build(s);
            let got = cast(&mut r, entrant);
            assert_eq!(got, expected, "{source}, {name} with {others:?}");
        }
    }
}

/// Spider-Punk ("Other Spiders you control have riot") and Tesak ("Other Dogs you control have
/// unleash") see the type Xenograft gives.
#[test]
fn xenograft_makes_a_bear_count_for_riot_and_unleash() {
    for (source, named, expected) in [
        ("Spider-Punk", "Spider", 1),
        ("Spider-Punk", "Dog", 0),
        ("Tesak, Judith's Hellhound", "Dog", 1),
        ("Tesak, Judith's Hellhound", "Spider", 0),
    ] {
        let mut s = table();
        let [source_id, xenograft, bear] =
            [source, "Xenograft", "Runeclaw Bear"].map(|name| card(&mut s, P0, name, Zone::Hand));
        let mut r = build(s);
        cast(&mut r, source_id);
        r.cast(xenograft).choose_option(named).resolve();
        assert_eq!(cast(&mut r, bear), expected, "{source}, {named}");
    }
}

/// CR 110.2a: P0 returns P1's creature, so it enters under P0's control and only P0's riot
/// applies. An entry no effect can change builds no projected board.
#[test]
fn riot_belongs_to_the_player_the_creature_enters_under() {
    for source in RIOT_SOURCES {
        for (controller, expected) in [(P0, 1), (P1, 0)] {
            let mut s = table();
            card(&mut s, controller, source, Zone::Battlefield);
            let bears = card(&mut s, P1, "Grizzly Bears", Zone::Graveyard);
            let reanimate = card(&mut s, P0, "Reanimate", Zone::Hand);
            let mut r = build(s);
            reset_battlefield_entry_projection_builds();
            r.cast(reanimate).target_object(bears).resolve();
            let got = counters(&mut r, bears);
            assert_eq!(got, expected, "{source} of {controller:?}");
            assert_eq!(battlefield_entry_projection_builds(), 0, "{source}");
        }
    }
}

/// CR 616.1b: Xantcha, cast by P0, enters under P1, so only P1's effects reach it.
#[test]
fn xantcha_counts_for_the_player_it_enters_under() {
    for source in ["Deanna Troi, Psychic Counsel", "Rhythm of the Wild"] {
        for (controller, expected) in [(P0, 0), (P1, 1)] {
            let mut s = table();
            card(&mut s, controller, source, Zone::Battlefield);
            let xantcha = card(&mut s, P0, "Xantcha, Sleeper Agent", Zone::Hand);
            let mut r = build(s);
            r.cast(xantcha).resolve();
            if source == "Rhythm of the Wild" && controller == P1 {
                assert!(
                    matches!(
                        r.state().waiting_for,
                        WaitingFor::ReplacementChoice { player: P1, .. }
                    ),
                    "P1 chooses for riot: {:?}",
                    r.state().waiting_for
                );
            }
            let got = counters(&mut r, xantcha);
            assert_eq!(got, expected, "{source} of {controller:?}");
            assert_eq!(r.state().objects[&xantcha].controller, P1);
        }
    }
}

/// CR 110.2b: P1 takes the Rusted Relic that P0 casts, so it enters under P1, and P1 makes the
/// choice of P1's Rhythm of the Wild. With P1's three Ornithopters it enters as a creature.
#[test]
fn riot_is_chosen_by_the_player_who_took_the_spell() {
    for (index, expected) in [(0, 1), (1, 0)] {
        let mut s = table();
        s.with_mana_pool(
            P1,
            (0..6)
                .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
                .collect(),
        );
        for name in [
            "Ornithopter",
            "Ornithopter",
            "Ornithopter",
            "Rhythm of the Wild",
        ] {
            card(&mut s, P1, name, Zone::Battlefield);
        }
        let snatch = card(&mut s, P1, "Aethersnatch", Zone::Hand);
        let relic = card(&mut s, P0, "Rusted Relic", Zone::Hand);
        let mut r = build(s);
        r.cast(relic).commit();
        r.act(GameAction::PassPriority).expect("P0 passes");
        r.cast(snatch).target_object(relic).resolve();
        r.advance_until_stack_empty();
        assert!(
            matches!(
                r.state().waiting_for,
                WaitingFor::ReplacementChoice { player: P1, .. }
            ),
            "P1 chooses for riot: {:?}",
            r.state().waiting_for
        );
        r.act(GameAction::ChooseReplacement { index })
            .expect("P1 answers");
        r.advance_until_stack_empty();
        assert_eq!(counters(&mut r, relic), expected, "answer {index}");
        assert_eq!(r.state().objects[&relic].controller, P1);
    }
}

/// Displaced Dinosaurs: P0 returns P1's Ornithopter, so it is "a historic permanent you control"
/// for P0 as it enters (CR 110.2a).
#[test]
fn displaced_dinosaurs_sees_the_player_a_permanent_enters_under() {
    for (controller, expected) in [(P0, 7), (P1, 0)] {
        let mut s = table();
        s.add_creature_from_oracle(
            controller,
            "Displaced Dinosaurs",
            7,
            7,
            "As a historic permanent you control enters, it becomes a 7/7 Dinosaur creature in addition to its other types. (Artifacts, legendaries, and Sagas are historic.)",
        );
        let ornithopter = card(&mut s, P1, "Ornithopter", Zone::Graveyard);
        let reanimate = card(&mut s, P0, "Reanimate", Zone::Hand);
        let mut r = build(s);
        r.cast(reanimate).target_object(ornithopter).resolve();
        let ornithopter = &r.state().objects[&ornithopter];
        assert_eq!(ornithopter.zone, Zone::Battlefield);
        assert_eq!(
            ornithopter.power(Reader::Outside),
            Some(expected),
            "{controller:?}"
        );
    }
}

/// Land Equilibrium: "it doesn't matter under whose control the land enters." P0 puts their own
/// land onto the battlefield under P1's control, so no opponent put one there.
#[test]
fn land_equilibrium_asks_who_puts_the_land() {
    let mut s = table();
    let equilibrium = card(&mut s, P0, "Land Equilibrium", Zone::Battlefield);
    for player in [P0, P1] {
        card(&mut s, player, "Forest", Zone::Battlefield);
    }
    let land = card(&mut s, P0, "Forest", Zone::Hand);
    let mut r = build(s);
    let request =
        ZoneMoveRequest::effect(land, Zone::Battlefield, equilibrium).under_control_of(P1);
    move_object_for_test(r.state_mut(), request, &mut Vec::new());
    let state = r.state();
    assert_eq!(state.objects[&land].controller, P1);
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { .. }),
        "no sacrifice: {:?}",
        state.waiting_for
    );
}

/// P0 casts `spell`, P1 takes it with Aethersnatch, and both resolve up to the first question the
/// entering permanent asks.
fn stolen(s: GameScenario, spell: &str) -> (GameRunner, ObjectId) {
    stolen_after(s, spell, |_| ())
}

/// [`stolen`], with `first` played before the spell is cast.
fn stolen_after(
    mut s: GameScenario,
    spell: &str,
    first: impl FnOnce(&mut GameRunner),
) -> (GameRunner, ObjectId) {
    s.with_mana_pool(
        P1,
        (0..6)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    let snatch = card(&mut s, P1, "Aethersnatch", Zone::Hand);
    let spell = card(&mut s, P0, spell, Zone::Hand);
    let mut r = build(s);
    first(&mut r);
    r.cast(spell).commit();
    r.act(GameAction::PassPriority).expect("P0 passes");
    while r.state().priority_player != P1 {
        r.act(GameAction::PassPriority).expect("pass to P1");
    }
    r.cast(snatch).target_object(spell).resolve();
    r.advance_until_stack_empty();
    (r, spell)
}

fn asked(r: &GameRunner, player: PlayerId) -> &WaitingFor {
    let prompt = &r.state().waiting_for;
    assert_eq!(prompt.acting_player(), Some(player), "{prompt:?}");
    prompt
}

fn copy_target(r: &GameRunner, player: PlayerId, target: ObjectId) -> GameAction {
    let prompt = asked(r, player);
    assert!(
        matches!(prompt, WaitingFor::CopyTargetChoice { valid_targets, .. } if valid_targets.len() > 1),
        "{prompt:?}"
    );
    GameAction::ChooseTarget {
        target: Some(TargetRef::Object(target)),
    }
}

/// CR 110.2b + CR 614.12a: P1 makes both choices of Clone.
#[test]
fn the_player_who_took_a_copy_spell_makes_both_choices() {
    let mut s = table();
    card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let lions = card(&mut s, P0, LIONS, Zone::Battlefield);
    let (mut r, clone) = stolen(s, "Clone");
    assert!(matches!(
        asked(&r, P1),
        WaitingFor::ReplacementChoice { .. }
    ));
    r.act(GameAction::ChooseReplacement { index: 0 })
        .expect("P1 accepts");
    let answer = copy_target(&r, P1, lions);
    r.act(answer).expect("P1 picks the creature");
    r.advance_until_stack_empty();
    let clone = &r.state().objects[&clone];
    assert_eq!(
        (clone.name.as_str(), clone.zone),
        (LIONS, Zone::Battlefield)
    );
    assert_eq!(clone.controller, P1);
}

/// CR 303.4f: the player who took Copy Enchantment also picks what the copied Pacifism enchants.
#[test]
fn the_player_who_took_an_aura_copy_chooses_its_host() {
    let mut s = table();
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let lions = card(&mut s, P0, LIONS, Zone::Battlefield);
    card(&mut s, P0, "Rhythm of the Wild", Zone::Battlefield);
    let pacifism = card(&mut s, P0, "Pacifism", Zone::Hand);
    let (mut r, copy) = stolen_after(s, "Copy Enchantment", |r| {
        r.cast(pacifism).target_object(bears).resolve();
    });
    asked(&r, P1);
    r.act(GameAction::ChooseReplacement { index: 0 })
        .expect("P1 accepts");
    let answer = copy_target(&r, P1, pacifism);
    r.act(answer).expect("P1 picks Pacifism");
    assert!(matches!(
        asked(&r, P1),
        WaitingFor::ReturnAsAuraTarget { .. }
    ));
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(lions)),
    })
    .expect("P1 picks the host");
    r.advance_until_stack_empty();
    let copy = &r.state().objects[&copy];
    assert_eq!((copy.name.as_str(), copy.controller), ("Pacifism", P1));
    assert_eq!(copy.attached_to, Some(lions.into()));
}

/// CR 614.12a: the mandatory choices follow the same player: Adaptive Automaton's creature type,
/// and the life Phyrexian Processor's controller pays (CR 118.1).
#[test]
fn the_player_who_took_the_spell_names_the_type_and_pays_the_life() {
    let (mut r, automaton) = stolen(table(), "Adaptive Automaton");
    assert!(matches!(asked(&r, P1), WaitingFor::NamedChoice { .. }));
    r.act(GameAction::ChooseOption {
        choice: "Dog".to_string(),
    })
    .expect("P1 names a type");
    r.advance_until_stack_empty();
    let automaton = &r.state().objects[&automaton];
    assert_eq!(
        (automaton.zone, automaton.controller),
        (Zone::Battlefield, P1)
    );
    assert!(automaton.card_types.subtypes.iter().any(|s| s == "Dog"));

    let (mut r, processor) = stolen(table(), "Phyrexian Processor");
    assert!(matches!(asked(&r, P1), WaitingFor::PayAmountChoice { .. }));
    r.act(GameAction::SubmitPayAmount { amount: 3 })
        .expect("P1 pays");
    r.advance_until_stack_empty();
    assert_eq!(r.state().objects[&processor].controller, P1);
    let life = |player: usize| r.state().players[player].life;
    assert_eq!((life(0), life(1)), (20, 17));
}

/// CR 800.4a: when P1 leaves at either question of the Clone P1 took, P1's control of the spell
/// ends and P0, who cast it, makes the choices that are left. When P0 leaves, P0's Clone does too.
#[test]
fn a_taken_clone_survives_only_its_thief_leaving() {
    for (leaves, at_second) in [(P1, false), (P1, true), (P0, false), (P0, true)] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        s.with_mana_pool(
            P0,
            (0..4)
                .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
                .collect(),
        );
        let bears = card(&mut s, PlayerId(2), "Grizzly Bears", Zone::Battlefield);
        card(&mut s, PlayerId(2), LIONS, Zone::Battlefield);
        let (mut r, clone) = stolen(s, "Clone");
        asked(&r, P1);
        if at_second {
            r.act(GameAction::ChooseReplacement { index: 0 })
                .expect("P1 accepts");
            copy_target(&r, P1, bears);
        }
        r.act(GameAction::Concede { player_id: leaves })
            .expect("the player leaves");
        for _ in 0..4 {
            match &r.state().waiting_for {
                WaitingFor::ReplacementChoice { .. } => {
                    asked(&r, P0);
                    r.act(GameAction::ChooseReplacement { index: 0 })
                        .expect("P0 accepts");
                }
                WaitingFor::CopyTargetChoice { .. } => {
                    let answer = copy_target(&r, P0, bears);
                    r.act(answer).expect("P0 picks the creature");
                }
                _ => break,
            }
        }
        r.advance_until_stack_empty();
        let entered = r
            .state()
            .objects
            .get(&clone)
            .filter(|clone| clone.zone == Zone::Battlefield)
            .map(|clone| (clone.name.clone(), clone.controller));
        let expected = (leaves == P1).then(|| ("Grizzly Bears".to_string(), P0));
        assert_eq!(
            entered, expected,
            "{leaves:?} leaves, second question: {at_second}"
        );
        if leaves == P0 {
            assert_eq!(r.state().objects[&clone].zone, Zone::Exile);
        }
        assert!(r.state().stack.is_empty() && r.state().pending_replacement.is_none());
        assert!(
            matches!(r.state().waiting_for, WaitingFor::Priority { .. }),
            "{:?}",
            r.state().waiting_for
        );
    }
}

/// CR 800.4a: P1 takes a creature spell and leaves at the riot question of P1's Rhythm of the Wild.
/// Both go with P1, so P0's creature enters without riot. When P0 leaves, so does the creature.
#[test]
fn a_taken_creature_enters_without_the_riot_of_a_player_who_left() {
    for leaves in [P1, P0] {
        let mut s = GameScenario::new_n_player(3, 42);
        s.at_phase(Phase::PreCombatMain);
        s.with_mana_pool(
            P0,
            (0..2)
                .map(|_| ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]))
                .collect(),
        );
        card(&mut s, P1, "Rhythm of the Wild", Zone::Battlefield);
        let (mut r, bears) = stolen(s, "Grizzly Bears");
        assert!(matches!(
            asked(&r, P1),
            WaitingFor::ReplacementChoice { .. }
        ));
        r.act(GameAction::Concede { player_id: leaves })
            .expect("the player leaves");
        r.advance_until_stack_empty();
        let state = r.state();
        assert!(
            matches!(state.waiting_for, WaitingFor::Priority { .. }),
            "{leaves:?}: {:?}",
            state.waiting_for
        );
        assert!(state.stack.is_empty() && state.pending_replacement.is_none());
        let entered = state
            .objects
            .get(&bears)
            .filter(|bears| bears.zone == Zone::Battlefield)
            .map(|bears| (bears.controller, bears.power(Reader::Outside)));
        assert_eq!(
            entered,
            (leaves == P1).then_some((P0, Some(2))),
            "{leaves:?}"
        );
        if leaves == P0 {
            assert_eq!(state.objects[&bears].zone, Zone::Exile);
        }
    }
}

const UPHILL_BATTLE: &str = "Creatures played by your opponents enter tapped.";

/// CR 601.2a: the player who cast a spell played it, whoever it enters under.
#[test]
fn uphill_battle_reads_who_cast_a_taken_spell() {
    for (hero, tapped) in [(P0, false), (P1, true)] {
        let mut s = table();
        s.add_enchantment_from_oracle(hero, "Uphill Battle", UPHILL_BATTLE);
        let (r, bears) = stolen(s, "Grizzly Bears");
        let bears = &r.state().objects[&bears];
        assert_eq!((bears.zone, bears.controller), (Zone::Battlefield, P1));
        assert_eq!(bears.tapped, tapped, "Uphill Battle of {hero:?}");
    }
}

/// CR 102.3: in Two-Headed Giant a teammate isn't an opponent.
#[test]
fn uphill_battle_spares_a_teammates_creature() {
    for (hero, tapped) in [(P1, false), (PlayerId(2), true)] {
        let mut s = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
        s.at_phase(Phase::PreCombatMain);
        s.with_mana_pool(
            P0,
            (0..2)
                .map(|_| ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]))
                .collect(),
        );
        s.add_enchantment_from_oracle(hero, "Uphill Battle", UPHILL_BATTLE);
        let bears = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
        let mut r = build(s);
        r.cast(bears).resolve();
        let bears = &r.state().objects[&bears];
        assert_eq!(bears.zone, Zone::Battlefield);
        assert_eq!(bears.tapped, tapped, "Uphill Battle of {hero:?}");
    }
}

/// CR 110.2a + CR 613.1b: P0 reanimates P1's Clone, so P0's Glorious Anthem counts it at once.
#[test]
fn a_reanimated_clone_counts_for_its_new_controller_at_once() {
    let mut s = table();
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    card(&mut s, P1, LIONS, Zone::Battlefield);
    card(&mut s, P0, "Glorious Anthem", Zone::Battlefield);
    let clone = card(&mut s, P1, "Clone", Zone::Graveyard);
    let reanimate = card(&mut s, P0, "Reanimate", Zone::Hand);
    let mut r = build(s);
    r.cast(reanimate).target_object(clone).resolve();
    asked(&r, P0);
    r.act(GameAction::ChooseReplacement { index: 0 })
        .expect("P0 accepts");
    let answer = copy_target(&r, P0, bears);
    r.act(answer).expect("P0 picks the creature");
    let clone = &r.state().objects[&clone];
    assert_eq!(
        (
            clone.name.as_str(),
            clone.controller,
            clone.power(Reader::Outside)
        ),
        ("Grizzly Bears", P0, Some(3))
    );
}

/// CR 800.4a: P1 takes a spell and leaves at the question it asks as it enters. P0, whose permanent
/// it is again, answers it instead: a creature type, a payment, an opponent, what to enchant.
#[test]
fn the_choices_of_a_player_who_left_pass_to_the_caster() {
    const P2: PlayerId = PlayerId(2);
    for name in [
        "Adaptive Automaton",
        "Phyrexian Processor",
        "Xantcha, Sleeper Agent",
        "Copy Enchantment",
    ] {
        let mut s = table_from(GameScenario::new_n_player(4, 42));
        let bears = card(&mut s, P2, "Grizzly Bears", Zone::Battlefield);
        card(&mut s, P2, LIONS, Zone::Battlefield);
        card(&mut s, P2, "Glorious Anthem", Zone::Battlefield);
        let pacifism = card(&mut s, P0, "Pacifism", Zone::Hand);
        let (mut r, entrant) = stolen_after(s, name, |r| {
            if name == "Copy Enchantment" {
                r.cast(pacifism).target_object(bears).resolve();
            }
        });
        if name == "Copy Enchantment" {
            r.act(GameAction::ChooseReplacement { index: 0 })
                .expect("P1 accepts");
            let answer = copy_target(&r, P1, pacifism);
            r.act(answer).expect("P1 picks Pacifism");
        }
        let question = std::mem::discriminant(asked(&r, P1));
        r.act(GameAction::Concede { player_id: P1 })
            .expect("P1 leaves");
        assert_eq!(std::mem::discriminant(asked(&r, P0)), question, "{name}");
        let answer = match name {
            "Adaptive Automaton" => GameAction::ChooseOption {
                choice: "Dog".to_string(),
            },
            "Phyrexian Processor" => GameAction::SubmitPayAmount { amount: 3 },
            "Copy Enchantment" => GameAction::ChooseTarget {
                target: Some(TargetRef::Object(bears)),
            },
            _ => GameAction::ChooseEntryController { opponent: P2 },
        };
        r.act(answer).expect("P0 answers");
        r.advance_until_stack_empty();
        let entrant = &r.state().objects[&entrant];
        let controller = if name.starts_with("Xantcha") { P2 } else { P0 };
        assert_eq!(
            (entrant.zone, entrant.controller),
            (Zone::Battlefield, controller),
            "{name}"
        );
        assert!(r.state().pending_replacement.is_none(), "{name}");
    }
}

/// P0 casts P2's Grizzly Bears with Hostage Taker, and P1 takes the spell. It is on the stack, or at
/// P1's riot choice.
fn taken_from_a_third_player(at_riot: bool) -> (GameRunner, ObjectId) {
    let mut s = table_from(GameScenario::new_n_player(4, 42));
    s.with_mana_pool(
        P1,
        (0..6)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    let spell = card(&mut s, PlayerId(2), "Grizzly Bears", Zone::Battlefield);
    let taker = card(&mut s, P0, "Hostage Taker", Zone::Hand);
    let snatch = card(&mut s, P1, "Aethersnatch", Zone::Hand);
    if at_riot {
        card(&mut s, P1, "Rhythm of the Wild", Zone::Battlefield);
    }
    let mut r = build(s);
    r.cast(taker).target_object(spell).resolve();
    r.advance_until_stack_empty();
    r.cast(spell).commit();
    r.act(GameAction::PassPriority).expect("P0 passes");
    r.cast(snatch).target_object(spell).commit();
    r.resolve_top();
    r.act(GameAction::DecideOptionalEffect { accept: false })
        .expect("P1 chooses no new targets");
    if at_riot {
        r.advance_until_stack_empty();
        assert!(matches!(
            asked(&r, P1),
            WaitingFor::ReplacementChoice { .. }
        ));
    }
    let taken = &r.state().objects[&spell];
    assert_eq!((taken.zone, taken.controller), (Zone::Stack, P1));
    (r, spell)
}

/// CR 110.2b + CR 800.4a: a spell P1 took is P1's, so it enters under P1 whoever else leaves, with
/// the spell on the stack or at the riot choice. It is exiled when its owner P2 leaves, and when P1
/// leaves after P0, who cast it (CR 800.4c), from the stack or from the battlefield.
#[test]
fn a_taken_spell_of_a_third_players_card_outlives_its_caster() {
    const P2: PlayerId = PlayerId(2);
    const P3: PlayerId = PlayerId(3);
    for (at_riot, leavers) in [
        (false, vec![P2]),
        (true, vec![P2]),
        (false, vec![P0]),
        (false, vec![P0, P1]),
        (true, vec![P0]),
        (true, vec![P3]),
        (true, vec![P0, P1]),
    ] {
        let (mut r, bears) = taken_from_a_third_player(at_riot);
        for &player_id in &leavers {
            r.act(GameAction::Concede { player_id })
                .expect("the player leaves");
        }
        r.advance_until_stack_empty();
        if leavers.contains(&P1) || leavers.contains(&P2) {
            assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
            assert!(r.state().pending_replacement.is_none());
            assert!(r.state().resolving_stack_entry.is_none());
            assert_eq!(r.state().objects[&bears].zone, Zone::Exile, "{leavers:?}");
            continue;
        }
        assert_eq!(counters(&mut r, bears), u32::from(at_riot), "{leavers:?}");
        assert_eq!(r.state().objects[&bears].controller, P1, "{leavers:?}");
        if leavers.contains(&P0) {
            r.act(GameAction::Concede { player_id: P1 })
                .expect("P1 leaves");
            assert_eq!(r.state().objects[&bears].zone, Zone::Exile);
        }
    }
}
