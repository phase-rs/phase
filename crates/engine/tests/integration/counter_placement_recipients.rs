//! phase-rs/phase#12772 + phase-rs/phase#11212: counter-placement replacements
//! read who receives the counters, and "would put" ones cover moved counters
//! (CR 122.5).
//!
//! Every card with behavior under test carries its printed Oracle text.

use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{ReplacementCandidateSummary, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const MOWU: &str = "Vigilance, trample\nIf one or more +1/+1 counters would be put on Mowu, that many plus one +1/+1 counters are put on it instead.";
const PIR: &str = "Partner with Toothy, Imaginary Friend (When this creature enters, target player may put Toothy into their hand from their library, then shuffle.)\nIf one or more counters would be put on a permanent your team controls, that many plus one of each of those kinds of counters are put on that permanent instead.";
const DOC_SAMSON: &str = "If you would put one or more counters on a permanent you control, put that many plus one of each of those kinds of counters on that permanent instead.\n{T}: Add X mana of any one color, where X is Doc Samson's power.";
const LAEZEL: &str = "If you would put one or more counters on a creature or planeswalker you control or on yourself, put that many plus one of each of those kinds of counters on that permanent or player instead.\nChoose a Background (You can have a Background as a second commander.)";
const VORINCLEX: &str = "Trample, haste\nIf you would put one or more counters on a permanent or player, put twice that many of each of those kinds of counters on that permanent or player instead.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";
const HALVING_SEASON: &str = "If an opponent would create one or more tokens, they create half that many of each of those kinds of tokens instead, rounded down.\nIf an opponent would put one or more counters on a permanent or player, they put half that many of each of those kinds of counters on that permanent or player instead, rounded down.";
const GRUMGULLY: &str =
    "Each other non-Human creature you control enters with an additional +1/+1 counter on it.";
const SERVANT: &str = "This creature enters with a +1/+1 counter on it.\nWhen this creature dies, put X +1/+1 counters on target creature you control, where X is the number of +1/+1 counters on this creature.";
const BATTLEGROWTH: &str = "Put a +1/+1 counter on target creature.";
const CORETAPPER: &str = "{T}: Put a charge counter on target artifact.\nSacrifice this creature: Put two charge counters on target artifact.";
const AETHER_HUB: &str = "When this land enters, you get {E} (an energy counter).\n{T}: Add {C}.\n{T}, Pay {E}: Add one mana of any color.";
const PROLOGUE: &str = "Each opponent gets a poison counter.\nDraw a card.";
const DELAY: &str = "Counter target spell. If the spell is countered this way, exile it with three time counters on it instead of putting it into its owner's graveyard. If it doesn't have suspend, it gains suspend. (At the beginning of its owner's upkeep, they remove a time counter. When the last is removed, they may play it without paying its mana cost. If it's a creature, it has haste.)";
const FATE_TRANSFER: &str = "Move all counters from target creature onto another target creature.";
const NESTING_GROUNDS: &str = "{T}: Add {C}.\n{1}, {T}: Move a counter from target permanent you control onto a second target permanent. Activate only as a sorcery.";

fn main_phase(mut scenario: GameScenario) -> GameScenario {
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn three_players() -> GameScenario {
    main_phase(GameScenario::new_n_player(3, 42))
}

/// P0+P1 against P2+P3.
fn two_headed_giant() -> GameScenario {
    main_phase(GameScenario::new_with_format(
        FormatConfig::two_headed_giant(),
        4,
        42,
    ))
}

fn pay_into_pool(scenario: &mut GameScenario, player: PlayerId, kinds: &[ManaType]) {
    let units = kinds
        .iter()
        .map(|kind| ManaUnit::new(*kind, ObjectId(0), false, vec![]))
        .collect();
    scenario.with_mana_pool(player, units);
}

fn spell(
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

fn battlegrowth(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    pay_into_pool(scenario, player, &[ManaType::Green]);
    spell(scenario, player, "Battlegrowth", "{G}", BATTLEGROWTH)
}

fn fate_transfer(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    pay_into_pool(scenario, player, &[ManaType::Blue, ManaType::Colorless]);
    spell(scenario, player, "Fate Transfer", "{1}{U/B}", FATE_TRANSFER)
}

fn creature(
    scenario: &mut GameScenario,
    player: PlayerId,
    name: &str,
    keywords: &[&str],
    text: &str,
) -> ObjectId {
    scenario
        .add_creature(player, name, 3, 3)
        .as_legendary()
        .from_oracle_text_with_keywords(keywords, text)
        .id()
}

fn mowu(scenario: &mut GameScenario) -> ObjectId {
    creature(
        scenario,
        P0,
        "Mowu, Loyal Companion",
        &["Vigilance", "Trample"],
        MOWU,
    )
}

fn pir(scenario: &mut GameScenario) -> ObjectId {
    creature(scenario, P0, "Pir, Imaginative Rascal", &[], PIR)
}

fn doc_samson(scenario: &mut GameScenario) -> ObjectId {
    creature(
        scenario,
        P0,
        "Doc Samson, Super Psychiatrist",
        &[],
        DOC_SAMSON,
    )
}

fn laezel(scenario: &mut GameScenario) -> ObjectId {
    creature(scenario, P0, "Lae'zel, Vlaakith's Champion", &[], LAEZEL)
}

fn vorinclex(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    creature(
        scenario,
        player,
        "Vorinclex, Monstrous Raider",
        &["Trample", "Haste"],
        VORINCLEX,
    )
}

fn bears(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario.add_creature(player, "Grizzly Bears", 2, 2).id()
}

fn loaded_bears(scenario: &mut GameScenario, player: PlayerId, count: u32) -> ObjectId {
    scenario
        .add_creature(player, "Grizzly Bears", 2, 2)
        .with_plus_counters(count)
        .id()
}

fn counters(runner: &GameRunner, id: ObjectId, kind: &CounterType) -> u32 {
    runner.state().objects[&id]
        .counters(Reader::Outside)
        .get(kind)
        .copied()
        .unwrap_or(0)
}

fn p1p1(runner: &GameRunner, id: ObjectId) -> u32 {
    counters(runner, id, &CounterType::Plus1Plus1)
}

fn charge(runner: &GameRunner, id: ObjectId) -> u32 {
    counters(runner, id, &CounterType::Generic("charge".to_string()))
}

fn pool(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[usize::from(player.0)]
        .mana_pool
        .total()
}

fn assert_settled(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "stack not empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected priority, got {:?}",
        runner.state().waiting_for
    );
}

fn give_priority(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..4 {
        if runner.state().waiting_for == (WaitingFor::Priority { player }) {
            return;
        }
        runner.act(GameAction::PassPriority).expect("pass priority");
    }
    assert_eq!(runner.state().waiting_for, WaitingFor::Priority { player });
}

/// Cast `spell` at `targets`, resolve it, and check that mana was spent.
fn cast(runner: &mut GameRunner, player: PlayerId, spell: ObjectId, targets: &[ObjectId]) {
    give_priority(runner, player);
    let before = pool(runner, player);
    runner.cast(spell).target_objects(targets).resolve();
    assert!(pool(runner, player) < before, "mana must be spent");
    assert_settled(runner);
}

/// Activate Nesting Grounds, moving one counter from `from` onto `onto`.
fn nesting_move(runner: &mut GameRunner, grounds: ObjectId, from: ObjectId, onto: ObjectId) {
    let before = pool(runner, P0);
    runner
        .activate(grounds, 1)
        .target_objects(&[from, onto])
        .resolve();
    assert!(pool(runner, P0) < before, "mana must be spent");
    assert_settled(runner);
}

fn nesting_grounds(scenario: &mut GameScenario) -> ObjectId {
    pay_into_pool(scenario, P0, &[ManaType::Colorless]);
    scenario
        .add_land_from_oracle(P0, "Nesting Grounds", NESTING_GROUNDS)
        .id()
}

#[test]
fn mowu_changes_only_counters_put_on_him() {
    let mut scenario = three_players();
    let mowu = mowu(&mut scenario);
    let own = bears(&mut scenario, P0);
    let theirs = bears(&mut scenario, P1);
    let spells = [(); 3].map(|()| battlegrowth(&mut scenario, P0));
    let mut runner = scenario.build();

    for (spell, target) in spells.into_iter().zip([mowu, own, theirs]) {
        cast(&mut runner, P0, spell, &[target]);
    }

    assert_eq!(p1p1(&runner, mowu), 2);
    assert_eq!(p1p1(&runner, own), 1);
    assert_eq!(p1p1(&runner, theirs), 1);
}

/// Ruling 2019-05-03 + CR 122.6: entry counters are counters put on Mowu.
#[test]
fn mowu_replacement_applies_as_he_enters() {
    let mut scenario = three_players();
    creature(&mut scenario, P0, "Grumgully, the Generous", &[], GRUMGULLY);
    let mowu = scenario
        .add_creature_to_hand(P0, "Mowu, Loyal Companion", 3, 3)
        .as_legendary()
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{G}"))
        .from_oracle_text_with_keywords(&["Vigilance", "Trample"], MOWU)
        .id();
    pay_into_pool(
        &mut scenario,
        P0,
        &[
            ManaType::Green,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    let mut runner = scenario.build();

    cast(&mut runner, P0, mowu, &[]);

    assert_eq!(runner.state().objects[&mowu].zone, Zone::Battlefield);
    assert_eq!(p1p1(&runner, mowu), 2);
}

#[test]
fn pir_changes_only_his_teams_permanents() {
    let mut scenario = three_players();
    pir(&mut scenario);
    let own = bears(&mut scenario, P0);
    let first = bears(&mut scenario, P1);
    let second = bears(&mut scenario, P2);
    let spells = [(); 3].map(|()| battlegrowth(&mut scenario, P0));
    let opposing = battlegrowth(&mut scenario, P1);
    let mut runner = scenario.build();

    for (spell, target) in spells.into_iter().zip([own, first, second]) {
        cast(&mut runner, P0, spell, &[target]);
    }
    assert_eq!(p1p1(&runner, own), 2);
    assert_eq!(p1p1(&runner, first), 1);
    assert_eq!(p1p1(&runner, second), 1);

    // The placer doesn't matter for Pir.
    cast(&mut runner, P1, opposing, &[own]);
    assert_eq!(p1p1(&runner, own), 4);
}

/// CR 102.4: a teammate's permanent is one "your team controls".
#[test]
fn pir_covers_a_teammate_in_two_headed_giant() {
    let mut scenario = two_headed_giant();
    pir(&mut scenario);
    let teammate = bears(&mut scenario, P1);
    let opponent = bears(&mut scenario, P2);
    let spells = [(); 2].map(|()| battlegrowth(&mut scenario, P0));
    let servant = scenario
        .add_creature_to_hand_from_oracle(P0, "Servant of the Scale", 0, 0, SERVANT)
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    pay_into_pool(&mut scenario, P0, &[ManaType::Green]);
    let mut runner = scenario.build();

    for (spell, target) in spells.into_iter().zip([teammate, opponent]) {
        cast(&mut runner, P0, spell, &[target]);
    }
    cast(&mut runner, P0, servant, &[]);

    assert_eq!(p1p1(&runner, teammate), 2);
    assert_eq!(p1p1(&runner, opponent), 1);
    assert_eq!(p1p1(&runner, servant), 2);
}

#[test]
fn doc_samson_needs_your_permanent_and_you_as_placer() {
    let mut scenario = three_players();
    doc_samson(&mut scenario);
    let own = bears(&mut scenario, P0);
    let other_own = bears(&mut scenario, P0);
    let theirs = bears(&mut scenario, P1);
    let spells = [(); 2].map(|()| battlegrowth(&mut scenario, P0));
    let opposing = battlegrowth(&mut scenario, P1);
    let mut runner = scenario.build();

    for (spell, target) in spells.into_iter().zip([own, theirs]) {
        cast(&mut runner, P0, spell, &[target]);
    }
    cast(&mut runner, P1, opposing, &[other_own]);

    assert_eq!(p1p1(&runner, own), 2);
    assert_eq!(p1p1(&runner, theirs), 1);
    assert_eq!(p1p1(&runner, other_own), 1);
}

#[test]
fn laezel_covers_only_your_creatures_and_planeswalkers() {
    let mut scenario = three_players();
    laezel(&mut scenario);
    let own = bears(&mut scenario, P0);
    let theirs = bears(&mut scenario, P1);
    let spells = [(); 2].map(|()| battlegrowth(&mut scenario, P0));
    let coretapper = scenario
        .add_creature_from_oracle(P0, "Coretapper", 1, 1, CORETAPPER)
        .as_artifact_creature()
        .id();
    let ornament = scenario.add_artifact_from_oracle(P0, "Ornament", "").id();
    let mut runner = scenario.build();

    for (spell, target) in spells.into_iter().zip([own, theirs]) {
        cast(&mut runner, P0, spell, &[target]);
    }
    give_priority(&mut runner, P0);
    runner
        .activate(coretapper, 0)
        .target_object(ornament)
        .resolve();
    assert_settled(&runner);

    assert_eq!(p1p1(&runner, own), 2);
    assert_eq!(p1p1(&runner, theirs), 1);
    assert_eq!(charge(&runner, ornament), 1);
}

/// CR 109.5: "yourself" is Lae'zel's controller.
#[test]
fn laezel_covers_counters_on_you_and_no_other_player() {
    let mut scenario = three_players();
    laezel(&mut scenario);
    let hub = scenario
        .add_land_to_hand(P0, "Aether Hub")
        .from_oracle_text(AETHER_HUB)
        .id();
    pay_into_pool(&mut scenario, P0, &[ManaType::Blue, ManaType::Colorless]);
    let prologue = spell(
        &mut scenario,
        P0,
        "Prologue to Phyresis",
        "{1}{U}",
        PROLOGUE,
    );
    scenario.add_card_to_library_top(P0, "Island");
    let mut runner = scenario.build();

    let card_id = runner.state().objects[&hub].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: hub,
            card_id,
        })
        .expect("play Aether Hub");
    runner.advance_until_stack_empty();
    assert_settled(&runner);
    assert_eq!(runner.state().players[0].energy, 2);

    cast(&mut runner, P0, prologue, &[]);

    assert_eq!(runner.state().players[1].poison_counters, 1);
    assert_eq!(runner.state().players[2].poison_counters, 1);
}

/// CR 109.2: an exiled card isn't "a creature".
#[test]
fn laezel_ignores_counters_on_a_card_in_exile() {
    let mut scenario = three_players();
    laezel(&mut scenario);
    let spell_bears = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    pay_into_pool(
        &mut scenario,
        P0,
        &[
            ManaType::Green,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Colorless,
        ],
    );
    let delay = spell(&mut scenario, P0, "Delay", "{1}{U}", DELAY);
    let mut runner = scenario.build();

    runner.cast(spell_bears).commit();
    cast(&mut runner, P0, delay, &[spell_bears]);

    assert_eq!(pool(&runner, P0), 0);
    assert_eq!(runner.state().objects[&spell_bears].zone, Zone::Exile);
    assert_eq!(counters(&runner, spell_bears, &CounterType::Time), 3);
}

#[test]
fn moved_counters_use_the_recipient() {
    enum Beside {
        Mowu,
        Pir,
    }
    for beside in [Beside::Mowu, Beside::Pir] {
        for onto_own in [true, false] {
            let mut scenario = three_players();
            // The recipient on your side is Mowu himself, or any other
            // permanent beside Pir.
            let own = match beside {
                Beside::Mowu => mowu(&mut scenario),
                Beside::Pir => {
                    pir(&mut scenario);
                    bears(&mut scenario, P0)
                }
            };
            let theirs = bears(&mut scenario, P1);
            let source = loaded_bears(&mut scenario, P0, 3);
            let transfer = fate_transfer(&mut scenario, P0);
            let mut runner = scenario.build();
            let (destination, expected) = if onto_own { (own, 4) } else { (theirs, 3) };

            cast(&mut runner, P0, transfer, &[source, destination]);

            assert_eq!(p1p1(&runner, source), 0);
            assert_eq!(p1p1(&runner, destination), expected);
        }
    }
}

#[test]
fn player_worded_replacements_apply_to_moved_counters() {
    for (controller, expected) in [(P0, 6), (P1, 1)] {
        let mut scenario = three_players();
        vorinclex(&mut scenario, controller);
        let source = loaded_bears(&mut scenario, P0, 3);
        let destination = bears(&mut scenario, P0);
        let transfer = fate_transfer(&mut scenario, P0);
        let mut runner = scenario.build();

        cast(&mut runner, P0, transfer, &[source, destination]);

        assert_eq!(p1p1(&runner, source), 0);
        assert_eq!(p1p1(&runner, destination), expected);
    }
}

#[test]
fn doc_samson_covers_counters_moved_onto_your_permanent_only() {
    for (recipient, expected) in [(P0, 4), (P1, 3)] {
        let mut scenario = three_players();
        doc_samson(&mut scenario);
        let source = loaded_bears(&mut scenario, P0, 3);
        let destination = bears(&mut scenario, recipient);
        let transfer = fate_transfer(&mut scenario, P0);
        let mut runner = scenario.build();

        cast(&mut runner, P0, transfer, &[source, destination]);

        assert_eq!(p1p1(&runner, source), 0);
        assert_eq!(p1p1(&runner, destination), expected);
    }
}

#[test]
fn laezel_covers_counters_moved_onto_your_creature_only() {
    enum Onto {
        OwnCreature,
        OwnLand,
        OpposingCreature,
    }
    for (onto, expected) in [
        (Onto::OwnCreature, 2),
        (Onto::OwnLand, 1),
        (Onto::OpposingCreature, 1),
    ] {
        let mut scenario = three_players();
        laezel(&mut scenario);
        let grounds = nesting_grounds(&mut scenario);
        let source = loaded_bears(&mut scenario, P0, 3);
        let destination = match onto {
            Onto::OwnCreature => bears(&mut scenario, P0),
            Onto::OwnLand => scenario.add_basic_land(P0, ManaColor::Green),
            Onto::OpposingCreature => bears(&mut scenario, P1),
        };
        let mut runner = scenario.build();

        nesting_move(&mut runner, grounds, source, destination);

        assert_eq!(p1p1(&runner, source), 2);
        assert_eq!(p1p1(&runner, destination), expected);
    }
}

/// CR 616.1: the destination's controller orders a doubler and a halver.
#[test]
fn a_moved_counter_offers_one_order_choice() {
    for (doubling_first, expected) in [(true, 3), (false, 2)] {
        let mut scenario = three_players();
        let doubler = vorinclex(&mut scenario, P0);
        let halver = scenario
            .add_enchantment_from_oracle(P1, "Halving Season", HALVING_SEASON)
            .id();
        let source = loaded_bears(&mut scenario, P0, 3);
        let destination = bears(&mut scenario, P1);
        let transfer = fate_transfer(&mut scenario, P0);
        let mut runner = scenario.build();

        runner
            .cast(transfer)
            .target_objects(&[source, destination])
            .resolve();
        let WaitingFor::ReplacementChoice {
            player, candidates, ..
        } = runner.state().waiting_for.clone()
        else {
            panic!("expected a choice, got {:?}", runner.state().waiting_for);
        };
        assert_eq!(player, P1);
        assert_eq!(candidates.len(), 2, "{candidates:?}");
        let first = if doubling_first { doubler } else { halver };
        let index = candidates
            .iter()
            .position(|c: &ReplacementCandidateSummary| c.source_id == first)
            .expect("the chosen source is a candidate");
        runner
            .act(GameAction::ChooseReplacement { index })
            .expect("choose the order");
        runner.advance_until_stack_empty();

        assert_settled(&runner);
        assert_eq!(pool(&runner, P0), 0);
        assert_eq!(p1p1(&runner, source), 0);
        assert_eq!(p1p1(&runner, destination), expected);
    }
}

/// CR 102.3: a teammate isn't an opponent.
#[test]
fn vorinclex_does_not_halve_a_teammates_counters() {
    let mut scenario = two_headed_giant();
    vorinclex(&mut scenario, P0);
    let teammate_source = loaded_bears(&mut scenario, P1, 3);
    let teammate_destination = bears(&mut scenario, P1);
    let teammate_target = bears(&mut scenario, P1);
    let opposing_source = loaded_bears(&mut scenario, P2, 3);
    let opposing_destination = bears(&mut scenario, P2);
    let teammate_transfer = fate_transfer(&mut scenario, P1);
    let teammate_growth = battlegrowth(&mut scenario, P1);
    let opposing_transfer = fate_transfer(&mut scenario, P2);
    let mut runner = scenario.build();

    cast(
        &mut runner,
        P1,
        teammate_transfer,
        &[teammate_source, teammate_destination],
    );
    cast(&mut runner, P1, teammate_growth, &[teammate_target]);
    cast(
        &mut runner,
        P2,
        opposing_transfer,
        &[opposing_source, opposing_destination],
    );

    assert_eq!(p1p1(&runner, teammate_destination), 3);
    assert_eq!(p1p1(&runner, teammate_target), 1);
    assert_eq!(p1p1(&runner, opposing_destination), 1);
}

/// CR 122.5: halving a one-counter move still removes the counter.
#[test]
fn a_halved_lone_counter_leaves_its_source() {
    let mut scenario = three_players();
    vorinclex(&mut scenario, P1);
    let grounds = nesting_grounds(&mut scenario);
    let source = loaded_bears(&mut scenario, P0, 1);
    let destination = bears(&mut scenario, P0);
    let mut runner = scenario.build();

    nesting_move(&mut runner, grounds, source, destination);

    assert_eq!(p1p1(&runner, source), 0);
    assert_eq!(p1p1(&runner, destination), 0);
}
