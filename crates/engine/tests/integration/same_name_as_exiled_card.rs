//! Issue #8405: "with the same name as the exiled card" / "a card exiled with ~"
//! names the source's linked exile (CR 607.2a + CR 201.2a), for anthem counts,
//! cast prohibitions, counter targets and triggers.

use engine::game::game_object::AttachTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AbilityKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastOfferKind, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);

const SCYTHE: &str = "Imprint — When this Equipment enters, search your library for a land card, exile it, then shuffle.\nEquipped creature gets +1/+1 for each land on the battlefield with the same name as the exiled card.\nEquip {3}";
const RESONATOR: &str = "{2}, {T}: Copy target triggered ability you control. You may choose new targets for the copy. (A triggered ability uses the words \"when,\" \"whenever,\" or \"at.\")";
const PULL: &str = "Put target face-up exiled card into its owner's graveyard.";
const BOOMERANG: &str = "Return target permanent to its owner's hand.";
const BINDING: &str = "When this enchantment enters, exile target nonland permanent an opponent controls until this enchantment leaves the battlefield.\nYour opponents can't cast spells with the same name as the exiled card.";
const ERASURE: &str = "Flash\nWhen this enchantment enters, exile target spell.\nYour opponents can't cast spells with the same name as the exiled card.\nWhen this enchantment leaves the battlefield, return the exiled card to its owner's hand.";
const RITUAL: &str = "Imprint — When this enchantment enters, exile target nonland permanent.\nPlayers can't cast spells with the same name as the exiled card.";
const CIRCU: &str = "Whenever you cast a blue spell, exile the top card of target player's library.\nWhenever you cast a black spell, exile the top card of target player's library.\nYour opponents can't cast spells with the same name as a card exiled with Circu.";
const UNSUMMON: &str = "Return target creature to its owner's hand.";
const MINDREAVER: &str = "Heroic — Whenever you cast a spell that targets this creature, exile the top three cards of target player's library.\n{U}{U}, Sacrifice this creature: Counter target spell with the same name as a card exiled with this creature.";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
const BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const SHOCK: &str = "Shock deals 2 damage to any target.";
const PARASITE: &str = "Imprint — When this creature enters, exile target land.\nWhenever a land an opponent controls with the same name as the exiled card enters, this creature deals 2 damage to that player.";
const CIRCLE: &str = "When this enchantment enters, exile target creature an opponent controls with mana value 3 or less until this enchantment leaves the battlefield.\nWhenever an opponent casts a Vampire spell with the same name as a card exiled with this enchantment, you gain 2 life.";

fn cost(shards: &[ManaCostShard], generic: u32) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

/// Three players in P0's main phase, each with ample real mana in pool.
fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1, P2] {
        let pool = [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ]
        .into_iter()
        .flat_map(|color| (0..20).map(move |_| ManaUnit::new(color, ObjectId(0), false, vec![])))
        .collect();
        scenario.with_mana_pool(player, pool);
    }
    scenario
}

/// Hand `player` the turn: active player, priority and an unused land drop.
fn give_turn(runner: &mut GameRunner, player: PlayerId) {
    let state = runner.state_mut();
    state.phase = Phase::PreCombatMain;
    state.active_player = player;
    state.priority_player = player;
    state.waiting_for = WaitingFor::Priority { player };
    state.lands_played_this_turn = 0;
    for seat in &mut state.players {
        seat.lands_played_this_turn = 0;
    }
}

fn pass(runner: &mut GameRunner) {
    runner.act(GameAction::PassPriority).expect("priority pass");
}

fn pass_until_priority(runner: &mut GameRunner, player: PlayerId) {
    for _ in 0..3 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { player: holder } if holder == player)
        {
            return;
        }
        pass(runner);
    }
}

/// Answer the current target prompt, if any, from `picks`.
fn answer_targets(runner: &mut GameRunner, picks: &[TargetRef]) -> bool {
    let slots = match &runner.state().waiting_for {
        WaitingFor::TargetSelection { target_slots, .. }
        | WaitingFor::TriggerTargetSelection { target_slots, .. } => target_slots,
        _ => return false,
    };
    let targets = slots
        .iter()
        .map(|slot| {
            picks
                .iter()
                .find(|pick| slot.legal_targets.contains(pick))
                .unwrap_or_else(|| panic!("no declared pick is legal: {:?}", slot.legal_targets))
                .clone()
        })
        .collect();
    runner
        .act(GameAction::SelectTargets { targets })
        .expect("declared targets are legal");
    true
}

/// Resolve the stack, answering target prompts, until it is empty or another
/// prompt (a library search) needs the caller.
fn settle(runner: &mut GameRunner, picks: &[TargetRef]) {
    for _ in 0..60 {
        if answer_targets(runner, picks) {
            continue;
        }
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
            || runner.state().stack.is_empty()
        {
            return;
        }
        pass(runner);
    }
    panic!("stack did not settle: {:?}", runner.state().waiting_for);
}

fn cast_action(runner: &GameRunner, card: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: card,
        card_id: runner.state().objects[&card].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

/// Put a spell on the stack and leave it there.
fn announce(runner: &mut GameRunner, card: ObjectId, picks: &[TargetRef]) {
    let action = cast_action(runner, card);
    runner.act(action).expect("cast is legal");
    answer_targets(runner, picks);
}

fn cast(runner: &mut GameRunner, card: ObjectId, picks: &[TargetRef]) {
    announce(runner, card, picks);
    settle(runner, picks);
}

/// A disposable copy of the game in which `player` holds priority on their turn.
fn probe(runner: &GameRunner, player: PlayerId) -> GameRunner {
    let mut probe = GameRunner::from_state(runner.state().clone());
    give_turn(&mut probe, player);
    probe
}

fn castable(runner: &GameRunner, player: PlayerId, card: ObjectId) -> bool {
    let mut probe = probe(runner, player);
    let action = cast_action(&probe, card);
    probe.act(action).is_ok()
}

fn search(runner: &mut GameRunner, chosen: &[ObjectId]) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::SearchChoice { player, .. } if player == P0),
        "expected P0's library search, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards {
            cards: chosen.to_vec(),
        })
        .expect("search answer");
    settle(runner, &[]);
}

fn pt(runner: &GameRunner, object: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&object];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

fn stats(n: i32) -> (Option<i32>, Option<i32>) {
    (Some(n), Some(n))
}

fn zone_of(runner: &GameRunner, object: ObjectId) -> Zone {
    runner.state().objects[&object].zone
}

fn life(runner: &GameRunner, player: PlayerId) -> i32 {
    runner.state().players[player.0 as usize].life
}

fn activated_index(runner: &GameRunner, source: ObjectId) -> usize {
    runner.state().objects[&source]
        .abilities
        .iter()
        .position(|ability| ability.kind == AbilityKind::Activated)
        .expect("source has an activated ability")
}

fn activate(runner: &mut GameRunner, source: ObjectId, picks: &[TargetRef]) {
    let ability_index = activated_index(runner, source);
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activation is legal");
    settle(runner, picks);
}

// ----- Strata Scythe -----

struct Scythe {
    scythe: ObjectId,
    bear: ObjectId,
    library_forests: [ObjectId; 2],
    library_island: ObjectId,
    p2_forest_in_hand: ObjectId,
    pull: ObjectId,
    boomerangs: [ObjectId; 2],
    resonator: ObjectId,
}

/// Lands on the battlefield: Forests P0 1, P1 2, P2 1; one Island each.
fn scythe_board() -> (GameRunner, Scythe) {
    let mut scenario = scenario();
    for (player, forests) in [(P0, 1), (P1, 2), (P2, 1)] {
        for _ in 0..forests {
            scenario.add_basic_land(player, engine::types::mana::ManaColor::Green);
        }
        scenario.add_basic_land(player, engine::types::mana::ManaColor::Blue);
    }
    let scythe = scenario
        .add_artifact_to_hand_from_oracle(P0, "Strata Scythe", SCYTHE)
        .with_subtypes(vec!["Equipment"])
        .from_oracle_text(SCYTHE)
        .with_mana_cost(cost(&[], 3))
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let library_forests = [
        scenario.add_land_to_library_top(P0, "Forest").id(),
        scenario.add_land_to_library_top(P0, "Forest").id(),
    ];
    let library_island = scenario.add_land_to_library_top(P0, "Island").id();
    let p2_forest_in_hand = scenario.add_land_to_hand(P2, "Forest").as_land().id();
    let pull = scenario
        .add_spell_to_hand_from_oracle(P0, "Pull from Eternity", true, PULL)
        .with_mana_cost(cost(&[ManaCostShard::White], 0))
        .id();
    let boomerangs = [(); 2].map(|()| {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Boomerang", true, BOOMERANG)
            .with_mana_cost(cost(&[ManaCostShard::Blue, ManaCostShard::Blue], 0))
            .id()
    });
    let resonator = scenario
        .add_artifact_from_oracle(P0, "Strionic Resonator", RESONATOR)
        .id();
    (
        scenario.build(),
        Scythe {
            scythe,
            bear,
            library_forests,
            library_island,
            p2_forest_in_hand,
            pull,
            boomerangs,
            resonator,
        },
    )
}

fn equip(runner: &mut GameRunner, board: &Scythe) {
    activate(runner, board.scythe, &[TargetRef::Object(board.bear)]);
    assert_eq!(
        runner.state().objects[&board.scythe].attached_to,
        Some(AttachTarget::Object(board.bear))
    );
}

/// Resolve the Scythe spell only, leaving its enters trigger on the stack.
fn scythe_enters(runner: &mut GameRunner, board: &Scythe) -> ObjectId {
    announce(runner, board.scythe, &[]);
    for _ in 0..3 {
        if zone_of(runner, board.scythe) == Zone::Battlefield {
            break;
        }
        pass(runner);
    }
    assert_eq!(runner.state().stack.len(), 1, "the enters trigger waits");
    runner.state().stack[0].id
}

/// CR 201.2a: every player's lands with the exiled card's name are counted, and
/// the count follows lands entering and leaving.
#[test]
fn scythe_counts_every_players_lands_with_the_exiled_name() {
    let (mut runner, board) = scythe_board();
    cast(&mut runner, board.scythe, &[]);
    search(&mut runner, &[board.library_forests[0]]);
    assert_eq!(zone_of(&runner, board.library_forests[0]), Zone::Exile);
    equip(&mut runner, &board);
    assert_eq!(pt(&runner, board.bear), stats(6));

    give_turn(&mut runner, P2);
    let card_id = runner.state().objects[&board.p2_forest_in_hand].card_id;
    runner
        .act(GameAction::PlayLand {
            object_id: board.p2_forest_in_hand,
            card_id,
        })
        .expect("P2 plays a Forest");
    assert_eq!(pt(&runner, board.bear), stats(7));

    give_turn(&mut runner, P0);
    cast(
        &mut runner,
        board.boomerangs[0],
        &[TargetRef::Object(board.p2_forest_in_hand)],
    );
    assert_eq!(pt(&runner, board.bear), stats(6));
}

#[test]
fn scythe_with_no_exiled_card_gives_no_bonus() {
    let (mut runner, board) = scythe_board();
    cast(&mut runner, board.scythe, &[]);
    search(&mut runner, &[]);
    equip(&mut runner, &board);
    assert_eq!(pt(&runner, board.bear), stats(2));
}

/// CR 607.3: with several exiled cards, a land sharing a name with any of them
/// counts once.
#[test]
fn scythe_with_two_exiled_cards_counts_each_matching_land_once() {
    for (second_is_island, expected) in [(true, 9), (false, 6)] {
        let (mut runner, board) = scythe_board();
        let trigger = scythe_enters(&mut runner, &board);
        activate(&mut runner, board.resonator, &[TargetRef::Object(trigger)]);
        search(&mut runner, &[board.library_forests[0]]);
        let second = if second_is_island {
            board.library_island
        } else {
            board.library_forests[1]
        };
        search(&mut runner, &[second]);
        assert_eq!(zone_of(&runner, second), Zone::Exile);
        equip(&mut runner, &board);
        assert_eq!(pt(&runner, board.bear), stats(expected));
    }
}

/// CR 611.3a: the bonus drops as soon as the card leaves exile.
#[test]
fn scythe_bonus_ends_when_the_exiled_card_leaves_exile() {
    let (mut runner, board) = scythe_board();
    cast(&mut runner, board.scythe, &[]);
    search(&mut runner, &[board.library_forests[0]]);
    equip(&mut runner, &board);
    assert_eq!(pt(&runner, board.bear), stats(6));

    cast(
        &mut runner,
        board.pull,
        &[TargetRef::Object(board.library_forests[0])],
    );
    assert_eq!(zone_of(&runner, board.library_forests[0]), Zone::Graveyard);
    assert_eq!(pt(&runner, board.bear), stats(2));
}

/// CR 400.7: a Scythe that left and returned is a new object; the old trigger's
/// card is not "the exiled card" for it.
#[test]
fn recast_scythe_ignores_the_old_triggers_card() {
    let (mut runner, board) = scythe_board();
    scythe_enters(&mut runner, &board);
    cast(
        &mut runner,
        board.boomerangs[0],
        &[TargetRef::Object(board.scythe)],
    );
    search(&mut runner, &[board.library_forests[0]]);
    assert_eq!(zone_of(&runner, board.scythe), Zone::Hand);
    assert_eq!(zone_of(&runner, board.library_forests[0]), Zone::Exile);

    cast(&mut runner, board.scythe, &[]);
    search(&mut runner, &[board.library_island]);
    equip(&mut runner, &board);
    assert_eq!(pt(&runner, board.bear), stats(5));
}

#[test]
fn recast_scythe_that_finds_nothing_has_no_bonus() {
    let (mut runner, board) = scythe_board();
    cast(&mut runner, board.scythe, &[]);
    search(&mut runner, &[board.library_forests[0]]);
    equip(&mut runner, &board);
    assert_eq!(pt(&runner, board.bear), stats(6));

    cast(
        &mut runner,
        board.boomerangs[0],
        &[TargetRef::Object(board.scythe)],
    );
    cast(&mut runner, board.scythe, &[]);
    search(&mut runner, &[]);
    equip(&mut runner, &board);
    assert_eq!(pt(&runner, board.bear), stats(2));
}

// ----- Cast prohibitions -----

fn bears_in_hand(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_hand(player, "Grizzly Bears", 2, 2)
        .with_mana_cost(cost(&[ManaCostShard::Green], 1))
        .id()
}

fn giant_in_hand(scenario: &mut GameScenario, player: PlayerId) -> ObjectId {
    scenario
        .add_creature_to_hand(player, "Hill Giant", 3, 3)
        .with_mana_cost(cost(&[ManaCostShard::Red], 3))
        .id()
}

/// Each player's copy of the exiled card (A) and an unrelated card (B).
struct Hands {
    a: [ObjectId; 3],
    b: [ObjectId; 3],
}

fn hands(scenario: &mut GameScenario) -> Hands {
    Hands {
        a: [P0, P1, P2].map(|player| bears_in_hand(scenario, player)),
        b: [P0, P1, P2].map(|player| giant_in_hand(scenario, player)),
    }
}

fn assert_named_lock(runner: &GameRunner, hands: &Hands, controller_locked: bool) {
    assert_eq!(castable(runner, P0, hands.a[0]), !controller_locked);
    for player in [P1, P2] {
        let seat = usize::from(player.0);
        assert!(!castable(runner, player, hands.a[seat]), "{player:?} A");
        assert!(castable(runner, player, hands.b[seat]), "{player:?} B");
    }
}

#[test]
fn ixalans_binding_locks_only_the_exiled_name() {
    let mut scenario = scenario();
    let hands = hands(&mut scenario);
    let target = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let binding = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Ixalan's Binding", BINDING)
        .with_mana_cost(cost(&[ManaCostShard::White], 3))
        .id();
    let mut runner = scenario.build();
    cast(&mut runner, binding, &[TargetRef::Object(target)]);
    assert_eq!(zone_of(&runner, target), Zone::Exile);
    assert_named_lock(&runner, &hands, false);
}

#[test]
fn ixalans_binding_with_nothing_exiled_locks_nothing() {
    let mut scenario = scenario();
    let hands = hands(&mut scenario);
    let binding = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Ixalan's Binding", BINDING)
        .with_mana_cost(cost(&[ManaCostShard::White], 3))
        .id();
    let mut runner = scenario.build();
    cast(&mut runner, binding, &[]);
    assert_eq!(zone_of(&runner, binding), Zone::Battlefield);
    assert!(castable(&runner, P1, hands.a[1]));
}

/// CR 607.2a: "Players" includes the controller, and the lock ends when the
/// card leaves exile.
#[test]
fn exclusion_ritual_locks_every_player_until_the_card_leaves_exile() {
    let mut scenario = scenario();
    let hands = hands(&mut scenario);
    let target = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let ritual = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Exclusion Ritual", RITUAL)
        .with_mana_cost(cost(&[ManaCostShard::White, ManaCostShard::White], 4))
        .id();
    let pull = scenario
        .add_spell_to_hand_from_oracle(P0, "Pull from Eternity", true, PULL)
        .with_mana_cost(cost(&[ManaCostShard::White], 0))
        .id();
    let mut runner = scenario.build();
    cast(&mut runner, ritual, &[TargetRef::Object(target)]);
    assert_eq!(zone_of(&runner, target), Zone::Exile);
    assert_named_lock(&runner, &hands, true);

    cast(&mut runner, pull, &[TargetRef::Object(target)]);
    assert_eq!(zone_of(&runner, target), Zone::Graveyard);
    assert!(castable(&runner, P0, hands.a[0]));
    assert!(castable(&runner, P1, hands.a[1]));
}

#[test]
fn ashioks_erasure_locks_only_the_exiled_spells_name() {
    let mut scenario = scenario();
    let hands = hands(&mut scenario);
    let spell = bears_in_hand(&mut scenario, P1);
    let erasure = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Ashiok's Erasure", ERASURE)
        .with_mana_cost(cost(&[ManaCostShard::Blue, ManaCostShard::Blue], 2))
        .id();
    let mut runner = scenario.build();
    give_turn(&mut runner, P1);
    announce(&mut runner, spell, &[]);
    pass_until_priority(&mut runner, P0);
    cast(&mut runner, erasure, &[TargetRef::Object(spell)]);
    assert_eq!(zone_of(&runner, spell), Zone::Exile);
    assert_named_lock(&runner, &hands, false);
}

#[test]
fn circu_locks_only_the_names_it_exiled() {
    let mut scenario = scenario();
    let hands = hands(&mut scenario);
    let top = scenario
        .add_creature_to_library_top(P1, "Grizzly Bears", 2, 2)
        .id();
    scenario
        .add_creature(P0, "Circu, Dimir Lobotomist", 2, 3)
        .from_oracle_text(CIRCU);
    let bystander = scenario.add_creature(P2, "Hill Giant", 3, 3).id();
    let unsummon = scenario
        .add_spell_to_hand_from_oracle(P0, "Unsummon", true, UNSUMMON)
        .with_mana_cost(cost(&[ManaCostShard::Blue], 0))
        .id();
    let mut runner = scenario.build();
    cast(
        &mut runner,
        unsummon,
        &[TargetRef::Object(bystander), TargetRef::Player(P1)],
    );
    assert_eq!(zone_of(&runner, top), Zone::Exile);
    assert_named_lock(&runner, &hands, false);
}

/// CR 709.4a: a split card in exile has both halves' names.
#[test]
fn erasure_on_a_split_card_locks_both_halves() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = scenario();
    let island = scenario.add_basic_land(P0, engine::types::mana::ManaColor::Blue);
    let first = scenario.add_real_card(P1, "Fire", Zone::Hand, db);
    let copies = [P1, P2].map(|player| {
        (
            player,
            scenario.add_real_card(player, "Fire", Zone::Hand, db),
        )
    });
    let unrelated = [P1, P2].map(|player| giant_in_hand(&mut scenario, player));
    let erasure = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Ashiok's Erasure", ERASURE)
        .with_mana_cost(cost(&[ManaCostShard::Blue, ManaCostShard::Blue], 2))
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    give_turn(&mut runner, P1);
    let action = cast_action(&runner, first);
    runner.act(action).expect("P1 casts the split card");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::ModalFaceChoice { .. }
    ));
    runner
        .act(GameAction::ChooseModalFace { back_face: true })
        .expect("Ice is castable");
    answer_targets(&mut runner, &[TargetRef::Object(island)]);
    pass_until_priority(&mut runner, P0);
    cast(&mut runner, erasure, &[TargetRef::Object(first)]);
    assert_eq!(zone_of(&runner, first), Zone::Exile);

    for (player, copy) in copies {
        for back_face in [false, true] {
            let mut probe = probe(&runner, player);
            let action = cast_action(&probe, copy);
            let refused = match probe.act(action) {
                Err(_) => true,
                Ok(result) => {
                    assert!(matches!(
                        result.waiting_for,
                        WaitingFor::ModalFaceChoice { .. }
                    ));
                    probe
                        .act(GameAction::ChooseModalFace { back_face })
                        .is_err()
                }
            };
            assert!(refused, "{player:?} back_face={back_face}");
        }
    }
    for (player, card) in [P1, P2].into_iter().zip(unrelated) {
        assert!(castable(&runner, player, card), "{player:?} unrelated");
    }
}

/// CR 715.4: an adventurer card in exile has only its creature name, so its
/// Adventure stays castable.
#[test]
fn erasure_on_an_adventurer_card_leaves_the_adventure_castable() {
    let Some(db) = shared_card_db() else {
        return;
    };
    let mut scenario = scenario();
    let first = scenario.add_real_card(P1, "Bonecrusher Giant", Zone::Hand, db);
    let copy = scenario.add_real_card(P1, "Bonecrusher Giant", Zone::Hand, db);
    let erasure = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Ashiok's Erasure", ERASURE)
        .with_mana_cost(cost(&[ManaCostShard::Blue, ManaCostShard::Blue], 2))
        .id();
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);

    give_turn(&mut runner, P1);
    let action = cast_action(&runner, first);
    runner.act(action).expect("P1 casts the adventurer card");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::CastOffer {
            kind: CastOfferKind::Adventure { .. },
            ..
        }
    ));
    runner
        .act(GameAction::ChooseAdventureFace { creature: true })
        .expect("creature face is castable");
    pass_until_priority(&mut runner, P0);
    cast(&mut runner, erasure, &[TargetRef::Object(first)]);
    assert_eq!(zone_of(&runner, first), Zone::Exile);

    for creature in [true, false] {
        let mut probe = probe(&runner, P1);
        let action = cast_action(&probe, copy);
        let waiting = probe
            .act(action)
            .expect("Stomp keeps the card castable")
            .waiting_for;
        let accepted = match waiting {
            WaitingFor::CastOffer { .. } => probe
                .act(GameAction::ChooseAdventureFace { creature })
                .is_ok(),
            // Only Stomp asks for a target.
            WaitingFor::TargetSelection { .. } => !creature,
            _ => creature,
        };
        assert_eq!(accepted, !creature, "creature={creature}");
    }
}

// ----- Mindreaver, Invader Parasite, Circle of Confinement -----

/// CR 113.7a: the sacrificed Mindreaver's exiled cards are read from last known
/// information, and only a spell with one of those names is a legal target.
#[test]
fn mindreaver_counters_only_a_spell_with_an_exiled_name() {
    let mut scenario = scenario();
    scenario.add_spell_to_library_top(P1, "Lightning Bolt", true);
    scenario.add_spell_to_library_top(P1, "Opt", true);
    scenario.add_spell_to_library_top(P1, "Cancel", true);
    let mindreaver = scenario
        .add_creature(P0, "Mindreaver", 2, 1)
        .from_oracle_text(MINDREAVER)
        .id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH)
        .with_mana_cost(cost(&[ManaCostShard::Green], 0))
        .id();
    let bolt = scenario
        .add_spell_to_hand_from_oracle(P1, "Lightning Bolt", true, BOLT)
        .with_mana_cost(cost(&[ManaCostShard::Red], 0))
        .id();
    let shock = scenario
        .add_spell_to_hand_from_oracle(P2, "Shock", true, SHOCK)
        .with_mana_cost(cost(&[ManaCostShard::Red], 0))
        .id();
    let mut runner = scenario.build();
    cast(
        &mut runner,
        growth,
        &[TargetRef::Object(mindreaver), TargetRef::Player(P1)],
    );
    assert_eq!(runner.state().exile_links.len(), 3);

    give_turn(&mut runner, P1);
    announce(&mut runner, bolt, &[TargetRef::Player(P0)]);
    pass_until_priority(&mut runner, P2);
    announce(&mut runner, shock, &[TargetRef::Player(P0)]);
    pass_until_priority(&mut runner, P0);

    let ability_index = activated_index(&runner, mindreaver);
    runner
        .act(GameAction::ActivateAbility {
            source_id: mindreaver,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activation is legal");
    if let WaitingFor::TargetSelection { target_slots, .. } = &runner.state().waiting_for {
        assert_eq!(target_slots[0].legal_targets, vec![TargetRef::Object(bolt)]);
    }
    answer_targets(&mut runner, &[TargetRef::Object(bolt)]);
    let targets = runner
        .state()
        .stack
        .last()
        .and_then(|entry| entry.ability())
        .map(|ability| ability.targets.clone());
    assert_eq!(targets, Some(vec![TargetRef::Object(bolt)]));
    assert_eq!(zone_of(&runner, mindreaver), Zone::Graveyard);

    settle(&mut runner, &[]);
    assert_eq!(zone_of(&runner, bolt), Zone::Graveyard);
    assert_eq!(life(&runner, P0), 18, "only Shock resolved");
}

#[test]
fn invader_parasite_damages_opponents_who_play_the_exiled_name() {
    let mut scenario = scenario();
    let target = scenario.add_basic_land(P0, engine::types::mana::ManaColor::Green);
    let parasite = scenario
        .add_creature_to_hand(P0, "Invader Parasite", 3, 2)
        .from_oracle_text(PARASITE)
        .with_mana_cost(cost(&[ManaCostShard::Red, ManaCostShard::Red], 3))
        .id();
    let plays = [
        (P1, "Forest"),
        (P2, "Forest"),
        (P0, "Forest"),
        (P2, "Island"),
    ]
    .map(|(player, name)| {
        (
            player,
            scenario.add_land_to_hand(player, name).as_land().id(),
        )
    });
    let mut runner = scenario.build();
    cast(&mut runner, parasite, &[TargetRef::Object(target)]);
    assert_eq!(zone_of(&runner, target), Zone::Exile);

    for (player, land) in plays {
        give_turn(&mut runner, player);
        let card_id = runner.state().objects[&land].card_id;
        runner
            .act(GameAction::PlayLand {
                object_id: land,
                card_id,
            })
            .expect("land drop");
        settle(&mut runner, &[]);
        assert_eq!(zone_of(&runner, land), Zone::Battlefield);
    }
    assert_eq!(
        [P0, P1, P2].map(|player| life(&runner, player)),
        [20, 18, 18]
    );
}

#[test]
fn circle_of_confinement_gains_life_only_for_the_exiled_name() {
    let mut scenario = scenario();
    let target = scenario
        .add_creature(P1, "Child of Night", 2, 1)
        .with_subtypes(vec!["Vampire"])
        .with_mana_cost(cost(&[ManaCostShard::Black], 1))
        .id();
    let circle = scenario
        .add_enchantment_to_hand_from_oracle(P0, "Circle of Confinement", CIRCLE)
        .with_mana_cost(cost(&[ManaCostShard::White], 1))
        .id();
    let same_name = scenario
        .add_creature_to_hand(P2, "Child of Night", 2, 1)
        .with_subtypes(vec!["Vampire"])
        .from_oracle_text("Lifelink")
        .with_mana_cost(cost(&[ManaCostShard::Black], 1))
        .id();
    let other_vampire = scenario
        .add_creature_to_hand(P1, "Vampire Nighthawk", 2, 3)
        .with_subtypes(vec!["Vampire"])
        .from_oracle_text("Flying\nDeathtouch\nLifelink")
        .with_mana_cost(cost(&[ManaCostShard::Black, ManaCostShard::Black], 1))
        .id();
    let mut runner = scenario.build();
    cast(&mut runner, circle, &[TargetRef::Object(target)]);
    assert_eq!(zone_of(&runner, target), Zone::Exile);

    for (player, spell) in [(P2, same_name), (P1, other_vampire)] {
        give_turn(&mut runner, player);
        cast(&mut runner, spell, &[]);
        assert_eq!(zone_of(&runner, spell), Zone::Battlefield);
        assert_eq!(life(&runner, P0), 22);
    }
}
