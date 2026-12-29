use engine::database::synthesis::synthesize_archenemy;
use engine::game::combat::AttackTarget;
use engine::game::deck_loading::create_scheme_deck_card;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::parser::parse_oracle_text;
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::counter::CounterType;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::statics::StaticMode;
use engine::types::{CoreType, Supertype, Zone};

const ELMINSTER: &str = "Whenever you scry, the next instant or sorcery spell you cast this turn costs {X} less to cast, where X is the number of cards looked at while scrying this way.\n[+2]: Draw a card, then scry 2.\n[−3]: Exile the top card of your library. Create a number of 1/1 blue Faerie Dragon creature tokens with flying equal to that card's mana value.\nElminster can be your commander.";
const KAZA: &str = "Flying, haste\n{T}: The next instant or sorcery spell you cast this turn costs {X} less to cast, where X is the number of Wizards you control as this ability resolves.";
const MUSE: &str = "Flying\nWhenever this creature attacks, the next instant or sorcery spell you cast this turn costs {X} less to cast, where X is this creature's power as this ability resolves.";
const CULTIST: &str = "Devoid (This card has no color.)\nWhen you cast this spell, remove all counters from up to one target permanent or opponent. The next spell you cast this turn costs {1} less to cast for each counter removed this way.\nDeathtouch";
const ARTILLERIST: &str = "Whenever you discard one or more cards, this creature deals that much damage to each opponent.\nCycling {1}{R} ({1}{R}, Discard this card: Draw a card.)\nWhen you cycle this card, it deals 1 damage to each opponent.";
const FEAR: &str = "Flying\nEerie — Whenever this creature or another enchantment you control enters and whenever you fully unlock a Room, tap up to one target creature and put a stun counter on it.\nStun counters can't be removed from permanents your opponents control. (They won't untap if they have stun counters.)";
const SAGE: &str = "When this creature enters, look at the top four cards of your library, then put them back in any order.";
const SPELLBINDING_SOPRANO: &str = "Whenever this creature attacks, instant and sorcery spells you cast this turn cost {1} less to cast.\nEncore {3}{R} ({3}{R}, Exile this card from your graveyard: For each opponent, create a token copy that attacks that opponent this turn if able. They gain haste. Sacrifice them at the beginning of the next end step. Activate only as a sorcery.)";
const BALLAD_OF_THE_BLACK_FLAG: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after IV.)\nI, II, III — Mill three cards. You may put a historic card from among them into your hand. (Artifacts, legendaries, and Sagas are historic.)\nIV — Historic spells you cast this turn cost {2} less to cast.";
const GOBLIN_MASKMAKER: &str =
    "Whenever this creature attacks, face-down spells you cast this turn cost {1} less to cast.";
const ROWAN: &str = "Menace\n{T}: Spells you cast this turn that are black and/or red cost {X} less to cast, where X is the amount of life you lost this turn. Activate only as a sorcery.";
const THE_PIECES: &str = "When you set this scheme in motion, draw two cards. Artifact spells you cast this turn cost {2} less to cast.";
const ROOTS_OF_ALL_EVIL: &str =
    "When you set this scheme in motion, create five 1/1 green Saproling creature tokens.";
const URZA_PLANESWALKER: &str = "You may activate the loyalty abilities of Urza twice each turn rather than only once.\n[+2]: Artifact, instant, and sorcery spells you cast this turn cost {2} less to cast. You gain 2 life.\n[+1]: Draw two cards, then discard a card.\n[0]: Create two 1/1 colorless Soldier artifact creature tokens.\n[−3]: Exile target nonland permanent.\n[−10]: Artifacts and planeswalkers you control gain indestructible until end of turn. Destroy all nonland permanents.";
const BATTERING_CRAGHORN: &str = "First strike\nMorph {1}{R}{R} (You may cast this card face down as a 2/2 creature for {3}. Turn it face up any time for its morph cost.)";

fn add_inspiration(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Inspiration", true, "Target player draws two cards.")
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{U}"))
        .id()
}

fn add_vitalizing_wind(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Vitalizing Wind",
            true,
            "Creatures you control get +7/+7 until end of turn.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{8}{G}"))
        .id()
}

fn add_murder(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, "Destroy target creature.")
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{B}{B}"))
        .id()
}

fn fund(runner: &mut GameRunner, generic: usize, colors: &[ManaType]) {
    for kind in colors
        .iter()
        .copied()
        .chain(std::iter::repeat_n(ManaType::Colorless, generic))
    {
        runner.state_mut().players[0].mana_pool.add(ManaUnit::new(
            kind,
            ObjectId(0),
            false,
            vec![],
        ));
    }
}

fn assert_inspiration_payment(runner: &mut GameRunner, spell: ObjectId, expected: usize) {
    fund(runner, 3, &[ManaType::Blue]);
    let before = runner.state().players[0].mana_pool.total();
    let cast = runner.cast(spell).target_player(P1).commit();
    assert!(
        cast.state().players[0]
            .mana_pool
            .units()
            .all(|unit| unit.color == ManaType::Colorless),
        "Inspiration must consume blue mana"
    );
    assert_eq!(
        before - cast.state().players[0].mana_pool.total(),
        expected,
        "mana actually paid for Inspiration"
    );
    let outcome = cast.resolve();
    assert_eq!(outcome.stack_size(), 0);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

fn assert_wind_payment(runner: &mut GameRunner, spell: ObjectId, expected: usize) {
    fund(runner, 8, &[ManaType::Green]);
    let before = runner.state().players[0].mana_pool.total();
    let cast = runner.cast(spell).commit();
    assert_eq!(
        before - cast.state().players[0].mana_pool.total(),
        expected,
        "mana actually paid for Vitalizing Wind"
    );
    let outcome = cast.resolve();
    assert_eq!(outcome.stack_size(), 0);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

fn add_elminster(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_planeswalker_from_oracle(P0, "Elminster", "Elminster", 5, ELMINSTER)
        .id()
}

fn finish_scry(runner: &mut GameRunner, expected_look_counts: &[usize]) {
    runner.advance_until_stack_empty();
    for &expected_look_count in expected_look_counts {
        let WaitingFor::ScryChoice { player, cards } = runner.state().waiting_for.clone() else {
            panic!("expected ScryChoice, got {}", runner.waiting_for_kind());
        };
        assert_eq!(player, P0);
        assert_eq!(cards.len(), expected_look_count);
        runner
            .act(GameAction::SelectCards { cards })
            .expect("keep the looked-at cards on top");
    }
    runner.advance_until_stack_empty();
    assert!(runner.state().stack.is_empty());
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
}

fn activate_elminster_plus_two(runner: &mut GameRunner, elminster: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: elminster,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Elminster's +2");
    finish_scry(runner, &[2]);
}

#[test]
fn elminster_sums_actual_look_counts_for_only_the_first_qualifying_spell() {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PostCombatMain)
        .with_library_top(P0, &["Island", "Forest"]);
    add_elminster(&mut scenario);
    let annelid = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Cryptic Annelid",
            1,
            4,
            "When this creature enters, scry 1, then scry 2, then scry 3. (To scry X, look at the top X cards of your library, then put any number of them on the bottom and the rest on top in any order.)",
        )
        .with_subtypes(vec!["Worm", "Beast"])
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{U}"))
        .id();
    let lion = scenario
        .add_creature_to_hand(P0, "Silvercoat Lion", 2, 2)
        .with_subtypes(vec!["Cat"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
        .id();
    let first = add_vitalizing_wind(&mut scenario);
    let second = add_vitalizing_wind(&mut scenario);
    let mut runner = scenario.build();

    fund(&mut runner, 3, &[ManaType::Blue]);
    runner.cast(annelid).commit();
    finish_scry(&mut runner, &[1, 2, 2]);
    // CR 701.22a: each trigger locks the look count of its own scry event.
    // The three triggers resolve last-in first-out (scry 3, 2, then 1), and
    // the third scry looked at only the two cards left in the library.
    let amounts: Vec<u32> = runner
        .state()
        .pending_spell_cost_reductions
        .iter()
        .map(|reduction| reduction.amount)
        .collect();
    assert_eq!(amounts, vec![2, 2, 1]);

    fund(&mut runner, 1, &[ManaType::White]);
    let outcome = runner.cast(lion).resolve();
    outcome.assert_zone(&[lion], Zone::Battlefield);
    assert_eq!(outcome.state().players[0].mana_pool.total(), 0);
    assert_wind_payment(&mut runner, first, 4);
    assert_wind_payment(&mut runner, second, 9);
}

fn cleanup_scenario(filler_count: usize) -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PostCombatMain)
        .with_library_top(P0, &["Island", "Forest", "Mountain"])
        .with_library_top(P1, &["Island", "Forest", "Mountain"]);
    let observer = scenario
        .add_creature_from_oracle(P0, "Magmakin Artillerist", 1, 4, ARTILLERIST)
        .with_subtypes(vec!["Elemental", "Pirate"])
        .id();
    let discard = scenario
        .add_land_to_hand(P0, "Island")
        .with_subtypes(vec!["Island"])
        .id();
    for _ in 1..filler_count {
        scenario
            .add_land_to_hand(P0, "Island")
            .with_subtypes(vec!["Island"]);
    }
    (scenario, observer, discard)
}

fn reach_cleanup_priority(runner: &mut GameRunner, observer: ObjectId, discard: ObjectId) {
    let turn = runner.state().turn_number;
    runner.advance_to_phase(Phase::Cleanup);
    let WaitingFor::DiscardToHandSize {
        player: P0,
        count,
        cards,
    } = &runner.state().waiting_for
    else {
        panic!("expected P0 to discard to hand size");
    };
    assert_eq!(*count, 1);
    assert!(cards.contains(&discard));
    let result = runner
        .act(GameAction::SelectCards {
            cards: vec![discard],
        })
        .expect("discard the Island to hand size");
    assert!(result
        .events
        .iter()
        .any(|event| matches!(event, engine::types::events::GameEvent::Discarded { .. })));
    assert_eq!(runner.state().phase, Phase::Cleanup);
    assert_eq!(runner.state().turn_number, turn);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(runner.state().stack[0].source_id, observer);
}

#[test]
fn elminster_unused_reduction_expires_at_cleanup() {
    let (mut scenario, _, _) = cleanup_scenario(1);
    let elminster = add_elminster(&mut scenario);
    let inspiration = add_inspiration(&mut scenario);
    let mut runner = scenario.build();

    activate_elminster_plus_two(&mut runner, elminster);
    assert_eq!(runner.state().pending_spell_cost_reductions.len(), 1);
    runner.advance_to_upkeep();
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(runner.state().active_player, P1);
    assert!(runner.state().pending_spell_cost_reductions.is_empty());
    runner
        .act(GameAction::PassPriority)
        .expect("pass P1 priority");
    assert_inspiration_payment(&mut runner, inspiration, 4);
}

#[test]
fn elminster_unused_reduction_expires_before_cleanup_priority() {
    let (mut scenario, observer, discard) = cleanup_scenario(6);
    let elminster = add_elminster(&mut scenario);
    let inspiration = add_inspiration(&mut scenario);
    let mut runner = scenario.build();
    let island = runner.state_mut().objects.get_mut(&discard).unwrap();
    island.card_types.supertypes.push(Supertype::Basic);
    island.base_card_types = island.card_types.clone();

    activate_elminster_plus_two(&mut runner, elminster);
    assert_eq!(runner.state().players[0].hand.len(), 8);
    assert_eq!(runner.state().pending_spell_cost_reductions.len(), 1);
    reach_cleanup_priority(&mut runner, observer, discard);
    assert_inspiration_payment(&mut runner, inspiration, 4);
}

#[test]
fn elminster_reduction_created_during_cleanup_priority_can_apply_there() {
    let (mut scenario, observer, discard) = cleanup_scenario(6);
    add_elminster(&mut scenario);
    let inspiration = add_inspiration(&mut scenario);
    let opt = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Opt",
            true,
            "Scry 1. (Look at the top card of your library. You may put that card on the bottom.)\nDraw a card.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{U}"))
        .id();
    let mut runner = scenario.build();

    reach_cleanup_priority(&mut runner, observer, discard);
    let turn = runner.state().turn_number;
    fund(&mut runner, 0, &[ManaType::Blue]);
    runner.cast(opt).commit();
    finish_scry(&mut runner, &[1]);
    assert_eq!(runner.state().phase, Phase::Cleanup);
    assert_eq!(runner.state().turn_number, turn);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
    assert_eq!(runner.state().pending_spell_cost_reductions.len(), 1);
    assert_inspiration_payment(&mut runner, inspiration, 3);
}

#[test]
fn unused_next_spell_modifier_expires_before_cleanup_priority() {
    let (mut scenario, observer, discard) = cleanup_scenario(6);
    let overmaster = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Overmaster",
            false,
            "The next instant or sorcery spell you cast this turn can't be countered.\nDraw a card.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .id();
    let inspiration = add_inspiration(&mut scenario);
    let mut runner = scenario.build();

    fund(&mut runner, 0, &[ManaType::Red]);
    runner.cast(overmaster).resolve();
    assert_eq!(runner.state().pending_next_spell_modifiers.len(), 1);
    reach_cleanup_priority(&mut runner, observer, discard);
    fund(&mut runner, 3, &[ManaType::Blue]);
    let cast = runner.cast(inspiration).target_player(P1).commit();
    let spell = cast.state().stack.last().expect("Inspiration is committed");
    assert_eq!(spell.source_id, inspiration);
    assert!(
        !cast.state().objects[&spell.source_id]
            .static_definitions
            .iter_all()
            .any(|definition| definition.mode == StaticMode::CantBeCountered),
        "the expired modifier must not make Inspiration uncounterable"
    );
}

#[test]
fn kaza_counts_friendly_wizards_at_resolution_and_locks_the_discount() {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P1, &["Island", "Forest"]);
    let kaza = scenario
        .add_creature_from_oracle(P0, "Kaza, Roil Chaser", 1, 2, KAZA)
        .with_subtypes(vec!["Human", "Wizard"])
        .id();
    let wizard = scenario
        .add_creature_from_oracle(P0, "Sage of Epityr", 1, 1, SAGE)
        .with_subtypes(vec!["Human", "Wizard"])
        .id();
    let response_victim = scenario
        .add_creature_from_oracle(P0, "Sage of Epityr", 1, 1, SAGE)
        .with_subtypes(vec!["Human", "Wizard"])
        .id();
    scenario
        .add_creature_from_oracle(P1, "Sage of Epityr", 1, 1, SAGE)
        .with_subtypes(vec!["Human", "Wizard"]);
    scenario
        .add_creature(P0, "Silvercoat Lion", 2, 2)
        .with_subtypes(vec!["Cat"]);
    let stinger = scenario
        .add_creature_from_oracle(
            P0,
            "Vithian Stinger",
            0,
            1,
            "{T}: This creature deals 1 damage to any target.\nUnearth {1}{R} ({1}{R}: Return this card from your graveyard to the battlefield. It gains haste. Exile it at the beginning of the next end step or if it would leave the battlefield. Unearth only as a sorcery.)",
        )
        .with_subtypes(vec!["Human", "Shaman"])
        .id();
    let response = add_murder(&mut scenario);
    let inspiration = add_inspiration(&mut scenario);
    let mut runner = scenario.build();

    runner
        .act(GameAction::ActivateAbility {
            source_id: kaza,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate Kaza");
    assert_eq!(runner.state().stack.len(), 1);
    fund(&mut runner, 1, &[ManaType::Black, ManaType::Black]);
    runner
        .cast(response)
        .target_object(response_victim)
        .resolve()
        .assert_zone(&[response_victim], Zone::Graveyard);
    assert_eq!(runner.state().pending_spell_cost_reductions.len(), 1);

    runner
        .activate(stinger, 0)
        .target_object(wizard)
        .resolve()
        .assert_zone(&[wizard], Zone::Graveyard);
    assert_inspiration_payment(&mut runner, inspiration, 2);
}

fn finish_combat(runner: &mut GameRunner) {
    for _ in 0..20 {
        if runner.state().phase == Phase::PostCombatMain {
            break;
        }
        match runner.state().waiting_for {
            WaitingFor::Priority { .. } => {
                runner.pass_holding_team().expect("pass combat priority");
            }
            WaitingFor::DeclareBlockers { .. } => {
                runner.declare_blockers(&[]).expect("declare no blockers");
            }
            ref prompt => panic!("unexpected combat prompt: {prompt:?}"),
        }
    }
    assert_eq!(runner.state().phase, Phase::PostCombatMain);
}

fn muse_pump_in_response(source_leaves: bool) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let muse = scenario
        .add_creature_from_oracle(P0, "Maelstrom Muse", 2, 4, MUSE)
        .with_subtypes(vec!["Djinn", "Wizard"])
        .id();
    let pump = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Giant Growth",
            true,
            "Target creature gets +3/+3 until end of turn.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
        .id();
    let murder = add_murder(&mut scenario);
    let bonesplitter = scenario
        .add_artifact_from_oracle(
            P0,
            "Bonesplitter",
            "Equipped creature gets +2/+0.\nEquip {1}",
        )
        .with_subtypes(vec!["Equipment"])
        .id();
    let payoff = add_vitalizing_wind(&mut scenario);
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(muse, AttackTarget::Player(P1))])
        .expect("attack with Muse");
    assert_eq!(runner.state().stack.len(), 1);

    fund(&mut runner, 0, &[ManaType::Green]);
    runner.cast(pump).target_object(muse).commit();
    runner.pass_both_players();
    assert_eq!(runner.state().stack.len(), 1);
    assert_eq!(
        runner.state().objects[&muse].power(Reader::Outside),
        Some(5)
    );

    if source_leaves {
        fund(&mut runner, 1, &[ManaType::Black, ManaType::Black]);
        runner.cast(murder).target_object(muse).commit();
        runner.pass_both_players();
        assert_eq!(runner.state().stack.len(), 1);
        assert!(!runner.state().battlefield.contains(&muse));
    }
    runner.advance_until_stack_empty();
    finish_combat(&mut runner);

    if !source_leaves {
        fund(&mut runner, 1, &[]);
        runner
            .activate(bonesplitter, 0)
            .target_object(muse)
            .resolve();
        assert_eq!(
            runner.state().objects[&muse].power(Reader::Outside),
            Some(7)
        );
    }
    assert_wind_payment(&mut runner, payoff, 4);
}

#[test]
fn maelstrom_muse_counts_a_pump_in_response() {
    muse_pump_in_response(false);
}

#[test]
fn maelstrom_muse_uses_last_known_power_if_it_leaves_in_response() {
    muse_pump_in_response(true);
}

#[test]
fn mutated_cultist_reduces_the_next_spell_by_counters_actually_removed() {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P1, &["Island", "Forest"]);
    let cultist = scenario
        .add_creature_to_hand(P0, "Mutated Cultist", 1, 3)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}"))
        .with_subtypes(vec!["Eldrazi", "Horror"])
        .from_oracle_text(CULTIST)
        .id();
    let fear = scenario
        .add_creature_from_oracle(P1, "Fear of Sleep Paralysis", 6, 6, FEAR)
        .with_subtypes(vec!["Nightmare"])
        .id();
    let target = scenario
        .add_creature(P0, "Silvercoat Lion", 2, 2)
        .with_subtypes(vec!["Cat"])
        .id();
    scenario.with_counter(target, CounterType::Plus1Plus1, 2);
    scenario.with_counter(target, CounterType::Stun, 1);
    let inspiration = add_inspiration(&mut scenario);
    let mut runner = scenario.build();
    let fear = runner.state_mut().objects.get_mut(&fear).unwrap();
    fear.card_types.core_types.push(CoreType::Enchantment);
    fear.base_card_types = fear.card_types.clone();
    let initial = runner.state().objects[&target].counters(Reader::Outside);
    assert_eq!(initial.get(&CounterType::Plus1Plus1), Some(&2));
    assert_eq!(initial.get(&CounterType::Stun), Some(&1));

    fund(&mut runner, 2, &[ManaType::Black]);
    let outcome = runner.cast(cultist).target_object(target).resolve();
    assert_eq!(outcome.stack_size(), 0);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    outcome.assert_zone(&[cultist], Zone::Battlefield);
    let remaining = outcome.state().objects[&target].counters(Reader::Outside);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining.get(&CounterType::Stun), Some(&1));
    assert_inspiration_payment(&mut runner, inspiration, 2);
}

fn add_stone_golem(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Stone Golem", 4, 4)
        .as_artifact_creature()
        .with_mana_cost(parse_mtgjson_mana_cost("{5}"))
        .id()
}

fn add_scathe_zombies(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Scathe Zombies", 2, 2)
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}"))
        .id()
}

/// Casts a spell without targets from a pool of its printed cost; returns the
/// mana actually paid.
fn mana_paid(
    runner: &mut GameRunner,
    spell: ObjectId,
    generic: usize,
    colors: &[ManaType],
) -> usize {
    fund(runner, generic, colors);
    let before = runner.state().players[0].mana_pool.total();
    let cast = runner.cast(spell).commit();
    let paid = before - cast.state().players[0].mana_pool.total();
    cast.resolve();
    paid
}

/// Attacks P1 with a creature whose attack trigger is then the only object on
/// the stack.
fn attack_with(runner: &mut GameRunner, attacker: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("declare the attacker");
    assert_eq!(runner.state().stack.len(), 1, "the attack trigger");
}

/// Spellbinding Soprano has attacked and her trigger is on the stack. Returns
/// Soprano, Inspiration, Stone Golem and Murder; P1 holds an Inspiration too.
fn soprano_attacks() -> (GameRunner, [ObjectId; 4]) {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island"; 6])
        .with_library_top(P1, &["Island"; 6]);
    let soprano = scenario
        .add_creature_from_oracle(P0, "Spellbinding Soprano", 2, 2, SPELLBINDING_SOPRANO)
        .with_subtypes(vec!["Human", "Bard"])
        .id();
    let inspiration = add_inspiration(&mut scenario);
    let golem = add_stone_golem(&mut scenario);
    let murder = add_murder(&mut scenario);
    scenario
        .add_spell_to_hand_from_oracle(P1, "Inspiration", true, "Target player draws two cards.")
        .with_mana_cost(parse_mtgjson_mana_cost("{3}{U}"));
    let mut runner = scenario.build();
    attack_with(&mut runner, soprano);
    (runner, [soprano, inspiration, golem, murder])
}

/// The same with her trigger resolved, in the second main phase.
fn soprano_has_attacked() -> (GameRunner, [ObjectId; 4]) {
    let (mut runner, cards) = soprano_attacks();
    runner.advance_until_stack_empty();
    finish_combat(&mut runner);
    (runner, cards)
}

/// CR 601.2f + CR 611.2a: Soprano's discount reaches P0's instants and
/// sorceries only, and only for the turn.
#[test]
fn spellbinding_soprano_discounts_only_instants_and_sorceries_all_turn() {
    let (mut runner, [_, inspiration, golem, _]) = soprano_has_attacked();

    // CR 109.5: "you" is Soprano's controller, so P1 pays the printed cost.
    let mut opposing = GameRunner::from_state(runner.state().clone());
    opposing
        .act(GameAction::PassPriority)
        .expect("pass P0 priority");
    let p1_inspiration = opposing.state().players[1].hand[0];
    for kind in [
        ManaType::Blue,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ] {
        opposing.state_mut().players[1].mana_pool.add(ManaUnit::new(
            kind,
            ObjectId(0),
            false,
            vec![],
        ));
    }
    let cast = opposing.cast(p1_inspiration).target_player(P1).commit();
    assert_eq!(cast.state().stack.len(), 1);
    assert_eq!(cast.state().players[1].mana_pool.total(), 0);

    // CR 514.2: "this turn" ends in the cleanup step.
    let mut next_turn = GameRunner::from_state(runner.state().clone());
    next_turn.advance_to_upkeep();
    assert_eq!(next_turn.state().active_player, P1);
    next_turn
        .act(GameAction::PassPriority)
        .expect("pass P1 priority");
    assert_inspiration_payment(&mut next_turn, inspiration, 4);

    assert_eq!(mana_paid(&mut runner, golem, 5, &[]), 5);
    assert_inspiration_payment(&mut runner, inspiration, 3);
}

/// CR 113.7a + CR 611.2c: the resolved effect does not hang on its source.
#[test]
fn spellbinding_soprano_discount_outlives_her() {
    let (mut runner, [soprano, inspiration, _, murder]) = soprano_has_attacked();
    fund(&mut runner, 1, &[ManaType::Black, ManaType::Black]);
    runner
        .cast(murder)
        .target_object(soprano)
        .resolve()
        .assert_zone(&[soprano], Zone::Graveyard);
    assert_inspiration_payment(&mut runner, inspiration, 3);
}

/// CR 113.7a: the triggered ability resolves although its source has left.
#[test]
fn spellbinding_soprano_discount_comes_if_she_dies_in_response() {
    let (mut runner, [soprano, inspiration, golem, murder]) = soprano_attacks();
    fund(&mut runner, 1, &[ManaType::Black, ManaType::Black]);
    runner.cast(murder).target_object(soprano).commit();
    runner.pass_both_players();
    assert_eq!(
        runner.state().stack.len(),
        1,
        "only her attack trigger is left"
    );
    assert!(!runner.state().battlefield.contains(&soprano));
    runner.advance_until_stack_empty();
    finish_combat(&mut runner);
    assert_eq!(mana_paid(&mut runner, golem, 5, &[]), 5);
    assert_inspiration_payment(&mut runner, inspiration, 3);
}

/// CR 704.5s + CR 113.7a: the Saga is sacrificed after its last chapter, whose
/// discount stays. CR 700.6: an artifact and a legendary spell are historic.
#[test]
fn ballad_of_the_black_flag_discounts_historic_spells_after_its_sacrifice() {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::Upkeep)
        .with_library_top(P0, &["Island"; 6])
        .with_library_top(P1, &["Island"; 6]);
    let ballad = scenario
        .add_enchantment_from_oracle(P0, "Ballad of the Black Flag", BALLAD_OF_THE_BLACK_FLAG)
        .with_subtypes(vec!["Saga"])
        .from_oracle_text(BALLAD_OF_THE_BLACK_FLAG)
        .id();
    scenario.with_counter(ballad, CounterType::Lore, 3);
    let golem = add_stone_golem(&mut scenario);
    let jedit = scenario
        .add_creature_to_hand(P0, "Jedit Ojanen", 5, 5)
        .as_legendary()
        .with_subtypes(vec!["Cat", "Warrior"])
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{W}{W}{U}"))
        .id();
    let inspiration = add_inspiration(&mut scenario);
    let mut runner = scenario.build();

    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().stack.len(), 1, "chapter IV");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&ballad].zone, Zone::Graveyard);

    assert_eq!(mana_paid(&mut runner, golem, 5, &[]), 3);
    assert_eq!(
        mana_paid(
            &mut runner,
            jedit,
            4,
            &[ManaType::White, ManaType::White, ManaType::Blue],
        ),
        5
    );
    assert_inspiration_payment(&mut runner, inspiration, 4);
}

/// CR 708.4: a spell cast face down is a face-down spell; the same turn's
/// face-up spells pay their printed cost.
#[test]
fn goblin_maskmaker_discounts_only_face_down_spells() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let maskmaker = scenario
        .add_creature_from_oracle(P0, "Goblin Maskmaker", 1, 2, GOBLIN_MASKMAKER)
        .with_subtypes(vec!["Goblin", "Citizen"])
        .id();
    let craghorn = scenario
        .add_creature_to_hand_from_oracle(P0, "Battering Craghorn", 3, 1, BATTERING_CRAGHORN)
        .with_subtypes(vec!["Goat", "Beast"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{R}{R}"))
        .id();
    let golem = add_stone_golem(&mut scenario);
    let mut runner = scenario.build();
    attack_with(&mut runner, maskmaker);
    runner.advance_until_stack_empty();
    finish_combat(&mut runner);

    // Three colorless mana cannot pay {2}{R}{R}: only the face-down cast is
    // legal.
    fund(&mut runner, 3, &[]);
    let card_id = runner.state().objects[&craghorn].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: craghorn,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Battering Craghorn face down");
    let spell = &runner.state().objects[&craghorn];
    assert!(spell.face_down && spell.zone == Zone::Stack);
    assert_eq!(runner.state().players[0].mana_pool.total(), 1);
    runner.advance_until_stack_empty();
    assert_eq!(mana_paid(&mut runner, golem, 5, &[]), 5);
}

/// CR 113.7a + CR 611.2c + CR 611.2d: Rowan's discount, fixed as her ability
/// resolves, is her controller's for the turn.
#[test]
fn rowan_discount_outlives_rowan() {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P0, &["Island"; 2]);
    let rowan = scenario
        .add_creature_from_oracle(P0, "Rowan, Scion of War", 4, 2, ROWAN)
        .as_legendary()
        .with_subtypes(vec!["Human", "Wizard"])
        .id();
    let sign = scenario
        .add_spell_to_hand_from_oracle(
            P0,
            "Sign in Blood",
            false,
            "Target player draws two cards and loses 2 life.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{B}{B}"))
        .id();
    let murder = add_murder(&mut scenario);
    let zombies = add_scathe_zombies(&mut scenario);
    let golem = add_stone_golem(&mut scenario);
    let mut runner = scenario.build();

    fund(&mut runner, 0, &[ManaType::Black, ManaType::Black]);
    runner
        .cast(sign)
        .target_player(P0)
        .resolve()
        .assert_life_delta(P0, -2);
    runner.activate(rowan, 0).resolve();
    fund(&mut runner, 1, &[ManaType::Black, ManaType::Black]);
    runner
        .cast(murder)
        .target_object(rowan)
        .resolve()
        .assert_zone(&[rowan], Zone::Graveyard);

    assert_eq!(mana_paid(&mut runner, zombies, 2, &[ManaType::Black]), 1);
    assert_eq!(mana_paid(&mut runner, golem, 5, &[]), 5);
}

fn scheme_face(name: &str, oracle: &str) -> CardFace {
    let parsed = parse_oracle_text(oracle, name, &[], &["Scheme".to_string()], &[]);
    let mut face = CardFace {
        name: name.to_string(),
        triggers: parsed.triggers,
        ..Default::default()
    };
    face.card_type.core_types.push(CoreType::Scheme);
    synthesize_archenemy(&mut face);
    face
}

/// CR 611.2c + CR 904.10: a scheme was never on the battlefield and is turned
/// face down once its trigger has resolved; the discount is its owner's.
#[test]
fn the_pieces_are_coming_together_discounts_artifact_spells() {
    let mut format = FormatConfig::archenemy();
    format.archenemy_player = Some(P0);
    let mut scenario = GameScenario::new_with_format(format, 2, 42);
    scenario
        .at_phase(Phase::Draw)
        .with_library_top(P0, &["Island"; 6])
        .with_library_top(P1, &["Island"; 6]);
    let golem = add_stone_golem(&mut scenario);
    let inspiration = add_inspiration(&mut scenario);
    let mut runner = scenario.build();
    let pieces = create_scheme_deck_card(
        runner.state_mut(),
        &scheme_face("The Pieces Are Coming Together", THE_PIECES),
        P0,
    );
    create_scheme_deck_card(
        runner.state_mut(),
        &scheme_face("Roots of All Evil", ROOTS_OF_ALL_EVIL),
        P0,
    );
    runner.state_mut().archenemy = Some(P0);

    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().stack.len(), 1, "the scheme's trigger");
    let hand = runner.state().players[0].hand.len();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().players[0].hand.len(), hand + 2);
    assert!(runner.state().objects[&pieces].face_down);

    assert_eq!(mana_paid(&mut runner, golem, 5, &[]), 3);
    assert_inspiration_payment(&mut runner, inspiration, 4);
}

/// CR 611.2 + CR 601.2f: Urza's [+2] activated twice makes two effects, and both apply.
#[test]
fn urza_planeswalker_plus_two_twice_takes_four_off_its_kinds() {
    let mut scenario = GameScenario::new();
    scenario
        .at_phase(Phase::PreCombatMain)
        .with_library_top(P1, &["Island"; 2]);
    let urza = scenario
        .add_planeswalker_from_oracle(P0, "Urza, Planeswalker", "Urza", 7, URZA_PLANESWALKER)
        .id();
    let golem = add_stone_golem(&mut scenario);
    let inspiration = add_inspiration(&mut scenario);
    let zombies = add_scathe_zombies(&mut scenario);
    let mut runner = scenario.build();

    runner.activate(urza, 0).resolve();
    runner.activate(urza, 0).resolve();
    assert_eq!(
        runner.state().objects[&urza].loyalty(Reader::Outside),
        Some(11)
    );

    assert_eq!(mana_paid(&mut runner, golem, 5, &[]), 1);
    assert_eq!(mana_paid(&mut runner, zombies, 2, &[ManaType::Black]), 3);
    assert_inspiration_payment(&mut runner, inspiration, 1);
}
