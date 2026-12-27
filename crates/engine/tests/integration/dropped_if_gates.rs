//! Instructions whose printed "if" must be checked as they are followed
//! (CR 608.2c): Wild Slash, Delve too Deep, Grizzled Angler, Enshrouding Mist,
//! Winnow and Henry Wu, InGen Geneticist. Every Oracle text is verbatim.

use engine::game::combat::AttackTarget;
use engine::game::game_object::BackFaceData;
use engine::game::morph::apply_face_down_creature_characteristics;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{FaceDownProfile, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

const WILD_SLASH: &str = "Ferocious — If you control a creature with power 4 or greater, damage can't be prevented this turn.\nWild Slash deals 2 damage to any target.";
const DELVE_TOO_DEEP: &str = "Delve (Each card you exile from your graveyard while casting this spell pays for {1}.)\nTarget creature gets -X/-X until end of turn. If X was 7 or greater, create a 7/7 black and red Demon creature token.";
const GRIZZLED_ANGLER: &str = "{T}: Mill two cards. Then if there is a colorless creature card in your graveyard, transform this creature. (To mill two cards, put the top two cards of your library into your graveyard.)";
const HENRY_WU: &str = "Henry Wu and other Human creatures you control have exploit. (When a creature with exploit enters, you may sacrifice a creature.)\nWhenever a creature you control exploits a non-Human creature, draw a card. If the exploited creature had power 3 or greater, create a Treasure token.";
const ENSHROUDING_MIST: &str = "Target creature gets +1/+1 until end of turn. Prevent all damage that would be dealt to it this turn. If it's renowned, untap it.";
const WINNOW: &str = "Destroy target nonland permanent if another permanent with the same name is on the battlefield.\nDraw a card.";
const LESSER_WEREWOLF: &str = "{B}: If this creature's power is 1 or more, it gets -1/-0 until end of turn and put a -0/-1 counter on target creature blocking or blocked by this creature. Activate only during the declare blockers step.";
const MURDER: &str = "Destroy target creature.";
const GIANT_GROWTH: &str = "Target creature gets +3/+3 until end of turn.";
const TOPAN_FREEBLADE: &str = "Vigilance (Attacking doesn't cause this creature to tap.)\nRenown 1 (When this creature deals combat damage to a player, if it isn't renowned, put a +1/+1 counter on it and it becomes renowned.)";
const RAKSHASA_GRAVECALLER: &str = "Exploit (When this creature enters, you may sacrifice a creature.)\nWhen this creature exploits a creature, create two 2/2 black Zombie creature tokens.";
const THRAGTUSK: &str = "When this creature enters, you gain 5 life.\nWhen this creature leaves the battlefield, create a 3/3 green Beast creature token.";
const REST_IN_PEACE: &str = "When this enchantment enters, exile all graveyards.\nIf a card or token would be put into a graveyard from anywhere, exile it instead.";

fn three_players() -> GameScenario {
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

/// The completion boundary: nothing left to resolve and the active player has
/// priority.
fn assert_complete(runner: &GameRunner) {
    assert!(runner.state().stack.is_empty(), "the stack must be empty");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P0),
        "P0 must have priority, got {:?}",
        runner.state().waiting_for
    );
}

/// Resolve everything on the stack by passing priority. Any prompt, a second
/// target choice included, fails the test.
fn resolve_without_prompts(runner: &mut GameRunner) -> Vec<GameEvent> {
    let mut events = Vec::new();
    for _ in 0..64 {
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "no choice may be asked for while resolving, got {:?}",
            runner.state().waiting_for
        );
        if runner.state().stack.is_empty() {
            break;
        }
        let result = runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
        events.extend(result.events);
    }
    assert_complete(runner);
    events
}

/// Pass priority until a player must choose something or the stack is empty.
fn pass_to_prompt(runner: &mut GameRunner) {
    for _ in 0..64 {
        if runner.state().stack.is_empty()
            || !matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("passing priority is legal");
    }
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn power(runner: &GameRunner, id: ObjectId) -> Option<i32> {
    runner.state().objects[&id].power(Reader::Outside)
}

fn toughness(runner: &GameRunner, id: ObjectId) -> Option<i32> {
    runner.state().objects[&id].toughness(Reader::Outside)
}

fn damage(runner: &GameRunner, id: ObjectId) -> u32 {
    runner.state().objects[&id].damage_marked(Reader::Outside)
}

fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner.state().players[usize::from(player.0)].hand.len()
}

/// Battlefield tokens P0 controls with `subtype`.
fn tokens(runner: &GameRunner, subtype: &str) -> Vec<ObjectId> {
    runner
        .state()
        .objects
        .values()
        .filter(|object| {
            object.zone == Zone::Battlefield
                && object.is_token
                && object.controller == P0
                && object.card_types.subtypes.iter().any(|s| s == subtype)
        })
        .map(|object| object.id)
        .collect()
}

// --- Wild Slash -----------------------------------------------------------

struct SlashBoard {
    runner: GameRunner,
    ally: ObjectId,
    giant: ObjectId,
    slash: ObjectId,
    murder: ObjectId,
    bolt: ObjectId,
}

/// P0 controls `ally`; P1 controls a Hill Giant that Enshrouding Mist made 4/4
/// with all damage to it prevented this turn, and a Rumbling Baloth if asked.
fn slash_board(ally: (&str, i32), p1_controls_baloth: bool) -> SlashBoard {
    let mut scenario = three_players();
    let (name, size) = ally;
    let ally = scenario.add_creature(P0, name, size, size).id();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    if p1_controls_baloth {
        scenario.add_creature(P1, "Rumbling Baloth", 4, 4);
    }
    let mist = scenario
        .add_spell_to_hand_from_oracle(P0, "Enshrouding Mist", true, ENSHROUDING_MIST)
        .id();
    let slash = scenario
        .add_spell_to_hand_from_oracle(P0, "Wild Slash", true, WILD_SLASH)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let bolt = scenario.add_bolt_to_hand(P0);
    let mut runner = scenario.build();
    runner.cast(mist).target_object(giant).commit();
    resolve_without_prompts(&mut runner);
    assert_eq!(toughness(&runner, giant), Some(4), "the Mist resolved");
    SlashBoard {
        runner,
        ally,
        giant,
        slash,
        murder,
        bolt,
    }
}

/// W1. CR 615.12 + CR 601.2c: with ferocious on, the damage can't be prevented,
/// and it goes to the target announced while casting without a second choice.
#[test]
fn wild_slash_with_ferocious_damages_its_announced_target() {
    let mut board = slash_board(("Rumbling Baloth", 4), false);
    board
        .runner
        .cast(board.slash)
        .target_object(board.giant)
        .commit();
    resolve_without_prompts(&mut board.runner);
    assert_eq!(damage(&board.runner, board.giant), 2);
    assert_eq!(zone(&board.runner, board.slash), Zone::Graveyard);
}

/// W2. An opponent's 4-power creature doesn't count: the damage is prevented.
#[test]
fn wild_slash_without_ferocious_leaves_prevention_working() {
    let mut board = slash_board(("Hill Giant", 3), true);
    board
        .runner
        .cast(board.slash)
        .target_object(board.giant)
        .commit();
    let events = resolve_without_prompts(&mut board.runner);
    let prevented: Vec<u32> = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented {
                target: TargetRef::Object(id),
                amount,
                ..
            } if *id == board.giant => Some(*amount),
            _ => None,
        })
        .collect();
    assert_eq!(prevented, vec![2], "the damage line still ran");
    assert_eq!(damage(&board.runner, board.giant), 0);
    assert_eq!(zone(&board.runner, board.slash), Zone::Graveyard);
}

/// W3. CR 608.2h: the condition is checked once, as Wild Slash resolves; losing
/// the creature later that turn doesn't bring prevention back.
#[test]
fn wild_slash_checks_ferocious_only_on_resolution() {
    let mut board = slash_board(("Rumbling Baloth", 4), false);
    let runner = &mut board.runner;
    runner.cast(board.slash).target_object(board.giant).commit();
    resolve_without_prompts(runner);
    assert_eq!(damage(runner, board.giant), 2);

    runner.cast(board.murder).target_object(board.ally).commit();
    resolve_without_prompts(runner);
    assert_eq!(zone(runner, board.ally), Zone::Graveyard);

    runner.cast(board.bolt).target_object(board.giant).commit();
    resolve_without_prompts(runner);
    assert_eq!(
        zone(runner, board.giant),
        Zone::Graveyard,
        "2 + 3 unprevented damage kills the 4/4"
    );
}

// --- Lesser Werewolf ------------------------------------------------------

/// CR 602.2b + CR 601.2c: the counter goes on the target chosen on activation;
/// the true "if" doesn't ask for it again.
#[test]
fn lesser_werewolf_counter_goes_on_the_activation_target() {
    let mut scenario = three_players();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let werewolf = scenario
        .add_creature_from_oracle(P1, "Lesser Werewolf", 2, 4, LESSER_WEREWOLF)
        .id();
    let mut runner = scenario.build();

    runner.advance_to_combat();
    runner
        .declare_attackers(&[(bears, AttackTarget::Player(P1))])
        .expect("Grizzly Bears attacks P1");
    for _ in 0..3 {
        if matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            runner
                .act(GameAction::PassPriority)
                .expect("every player passes in the declare attackers step");
        }
    }
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::DeclareBlockers { player, .. } if player == P1),
        "P1 must declare blockers, got {:?}",
        runner.state().waiting_for
    );
    runner
        .declare_blockers(&[(werewolf, bears)])
        .expect("Lesser Werewolf blocks");
    assert_complete(&runner);
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes in the declare blockers step");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 must have priority, got {:?}",
        runner.state().waiting_for
    );

    let _ = runner.state_mut().add_mana_to_pool(
        P1,
        ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]),
    );
    // The blocked creature is the only legal target, so it is chosen unasked.
    runner
        .act(GameAction::ActivateAbility {
            source_id: werewolf,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the ability can be activated in the declare blockers step");
    assert_eq!(runner.state().stack.len(), 1);

    resolve_without_prompts(&mut runner);
    assert_eq!(power(&runner, werewolf), Some(1), "it got -1/-0");
    assert_eq!(
        runner.state().objects[&bears]
            .counters(Reader::Outside)
            .get(&CounterType::PowerToughness {
                power: 0,
                toughness: -1
            })
            .copied(),
        Some(1)
    );
    assert_eq!(toughness(&runner, bears), Some(1));
}

// --- Delve too Deep -------------------------------------------------------

/// Cast Delve too Deep on P1's Hill Giant, exiling `delved` graveyard cards.
/// Returns the runner and the cards exiled.
fn delve_too_deep(x: u32, mana: usize, delved: usize) -> (GameRunner, Vec<ObjectId>) {
    let mut scenario = three_players();
    let giant = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let fuel: Vec<ObjectId> = (0..delved)
        .map(|_| scenario.add_land_to_graveyard(P0, "Swamp").id())
        .collect();
    let spell = scenario
        .add_spell_to_hand(P0, "Delve too Deep", false)
        .from_oracle_text_with_keywords(&["Delve"], DELVE_TOO_DEEP)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::X, ManaCostShard::Black],
            generic: 0,
        })
        .id();
    scenario.with_mana_pool(
        P0,
        (0..mana)
            .map(|_| ManaUnit::new(ManaType::Black, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = scenario.build();
    runner
        .cast(spell)
        .x(x)
        .target_object(giant)
        .delve_with(&fuel)
        .commit();
    resolve_without_prompts(&mut runner);
    assert_eq!(zone(&runner, giant), Zone::Graveyard, "-X/-X was applied");
    (runner, fuel)
}

fn assert_one_demon(runner: &GameRunner) {
    let demons = tokens(runner, "Demon");
    assert_eq!(demons.len(), 1);
    let demon = demons[0];
    assert_eq!(
        (power(runner, demon), toughness(runner, demon)),
        (Some(7), Some(7))
    );
    let colors = &runner.state().objects[&demon].color;
    assert_eq!(colors.len(), 2);
    assert!(colors.contains(&ManaColor::Black) && colors.contains(&ManaColor::Red));
}

/// D1.
#[test]
fn delve_too_deep_with_x_seven_creates_the_demon() {
    let (runner, _) = delve_too_deep(7, 8, 0);
    assert_one_demon(&runner);
}

/// D2.
#[test]
fn delve_too_deep_with_x_six_creates_nothing() {
    let (runner, _) = delve_too_deep(6, 7, 0);
    assert!(tokens(&runner, "Demon").is_empty());
}

/// D3. CR 107.3a + CR 702.66a: X is the announced value however it was paid for.
#[test]
fn delve_too_deep_counts_the_announced_x_when_delved() {
    let (runner, fuel) = delve_too_deep(7, 2, 6);
    assert_one_demon(&runner);
    assert_eq!(fuel.len(), 6);
    assert!(fuel.iter().all(|&card| zone(&runner, card) == Zone::Exile));
}

// --- Grizzled Angler ------------------------------------------------------

/// Grisly Anglerfish's characteristics. Its activated ability plays no part here.
fn grisly_anglerfish() -> BackFaceData {
    BackFaceData {
        is_swap_snapshot: false,
        trigger_printed_origins: Vec::new(),
        name: "Grisly Anglerfish".to_string(),
        power: Some(4),
        toughness: Some(5),
        loyalty: None,
        printed_loyalty: None,
        defense: None,
        card_types: CardType {
            supertypes: vec![],
            core_types: vec![CoreType::Creature],
            subtypes: vec!["Eldrazi".to_string(), "Fish".to_string()],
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

fn add_angler(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Grizzled Angler", 2, 3, GRIZZLED_ANGLER)
        .with_color(vec![ManaColor::Blue])
        .id()
}

fn build_with_back_face(scenario: GameScenario, angler: ObjectId) -> GameRunner {
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&angler)
        .expect("Grizzled Angler exists")
        .back_face = Some(grisly_anglerfish());
    runner
}

fn activate_angler(runner: &mut GameRunner, angler: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: angler,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("{T} can be paid");
    resolve_without_prompts(runner);
}

/// G1. CR 608.2c: the check follows the mill, so a card milled now counts.
#[test]
fn grizzled_angler_transforms_when_it_mills_a_colorless_creature_card() {
    let mut scenario = three_players();
    let angler = add_angler(&mut scenario);
    let mountain = scenario.add_land_to_library_top(P0, "Mountain").id();
    let ornithopter = scenario
        .add_creature_to_library_top(P0, "Ornithopter", 0, 2)
        .as_artifact_creature()
        .id();
    let mut runner = build_with_back_face(scenario, angler);
    activate_angler(&mut runner, angler);
    assert_eq!(zone(&runner, mountain), Zone::Graveyard);
    assert_eq!(zone(&runner, ornithopter), Zone::Graveyard);
    let object = &runner.state().objects[&angler];
    assert!(object.transformed);
    assert_eq!(object.name, "Grisly Anglerfish");
}

/// G2. CR 109.2a: a green creature card, a colorless noncreature card, and an
/// opponent's colorless creature card all fail the description.
#[test]
fn grizzled_angler_stays_without_its_own_colorless_creature_card() {
    let mut scenario = three_players();
    let angler = add_angler(&mut scenario);
    let bears = scenario
        .add_creature_to_library_top(P0, "Grizzly Bears", 2, 2)
        .with_color(vec![ManaColor::Green])
        .id();
    let ring = scenario
        .add_creature_to_library_top(P0, "Sol Ring", 0, 0)
        .as_artifact()
        .id();
    scenario
        .add_creature_to_graveyard(P1, "Ornithopter", 0, 2)
        .as_artifact_creature();
    let mut runner = build_with_back_face(scenario, angler);
    activate_angler(&mut runner, angler);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(zone(&runner, ring), Zone::Graveyard);
    let object = &runner.state().objects[&angler];
    assert!(object.tapped, "the ability was activated");
    assert!(!object.transformed);
    assert_eq!(object.name, "Grizzled Angler");
}

/// G3. The condition is read only while the ability resolves (ruling): another
/// spell resolving with the card already in the graveyard changes nothing.
#[test]
fn grizzled_angler_checks_only_while_its_ability_resolves() {
    let mut scenario = three_players();
    let angler = add_angler(&mut scenario);
    scenario.add_land_to_library_top(P0, "Mountain");
    scenario.add_land_to_library_top(P0, "Mountain");
    scenario
        .add_creature_to_graveyard(P0, "Ornithopter", 0, 2)
        .as_artifact_creature();
    let bolt = scenario.add_bolt_to_hand(P0);
    let mut runner = build_with_back_face(scenario, angler);

    runner.cast(bolt).target_player(P1).commit();
    resolve_without_prompts(&mut runner);
    assert_eq!(runner.life(P1), 17);
    assert!(!runner.state().objects[&angler].transformed);

    activate_angler(&mut runner, angler);
    assert!(runner.state().objects[&angler].transformed);
}

// --- Enshrouding Mist -----------------------------------------------------

/// Cast Enshrouding Mist on P0's tapped Topan Freeblade.
fn mist_on_tapped_freeblade(renowned: bool) -> (GameRunner, ObjectId) {
    let mut scenario = three_players();
    let add_freeblade = |scenario: &mut GameScenario| {
        scenario
            .add_creature(P0, "Topan Freeblade", 2, 2)
            .with_subtypes(vec!["Human", "Soldier"])
            .from_oracle_text_with_keywords(&["Renown", "Vigilance"], TOPAN_FREEBLADE)
            .id()
    };
    let target = add_freeblade(&mut scenario);
    let other = add_freeblade(&mut scenario);
    let mist = scenario
        .add_spell_to_hand_from_oracle(P0, "Enshrouding Mist", true, ENSHROUDING_MIST)
        .id();
    let mut runner = scenario.build();
    let objects = &mut runner.state_mut().objects;
    let object = objects.get_mut(&target).expect("the target exists");
    object.tapped = true;
    object.is_renowned = renowned;
    objects
        .get_mut(&other)
        .expect("the other Freeblade exists")
        .is_renowned = true;
    runner.cast(mist).target_object(target).commit();
    resolve_without_prompts(&mut runner);
    assert_eq!(
        (power(&runner, target), toughness(&runner, target)),
        (Some(3), Some(3)),
        "the +1/+1 was applied"
    );
    (runner, target)
}

/// E1.
#[test]
fn enshrouding_mist_untaps_a_renowned_target() {
    let (runner, target) = mist_on_tapped_freeblade(true);
    assert!(!runner.state().objects[&target].tapped);
}

/// E2. CR 702.112b: "it" is the target; another renowned creature doesn't count.
#[test]
fn enshrouding_mist_leaves_a_target_that_is_not_renowned_tapped() {
    let (runner, target) = mist_on_tapped_freeblade(false);
    assert!(runner.state().objects[&target].tapped);
}

// --- Winnow ---------------------------------------------------------------

fn add_winnow(scenario: &mut GameScenario) -> ObjectId {
    scenario.with_library_top(P0, &["Plains", "Plains"]);
    scenario
        .add_spell_to_hand_from_oracle(P0, "Winnow", true, WINNOW)
        .id()
}

/// N1.
#[test]
fn winnow_destroys_a_permanent_that_shares_its_name() {
    let mut scenario = three_players();
    let target = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let twin = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let winnow = add_winnow(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(winnow).target_object(target).commit();
    let hand = hand_size(&runner, P0);
    resolve_without_prompts(&mut runner);
    assert_eq!(zone(&runner, target), Zone::Graveyard);
    assert_eq!(zone(&runner, twin), Zone::Battlefield);
    assert_eq!(hand_size(&runner, P0), hand + 1);
}

/// N2. The target itself and a card in a graveyard aren't "another permanent".
#[test]
fn winnow_spares_the_only_permanent_with_its_name() {
    let mut scenario = three_players();
    let target = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    scenario.add_creature_to_graveyard(P1, "Grizzly Bears", 2, 2);
    let winnow = add_winnow(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(winnow).target_object(target).commit();
    let hand = hand_size(&runner, P0);
    resolve_without_prompts(&mut runner);
    assert_eq!(zone(&runner, target), Zone::Battlefield);
    assert_eq!(hand_size(&runner, P0), hand + 1, "the draw still happens");
}

/// N3. CR 608.2c: the condition is checked on resolution, not on casting.
#[test]
fn winnow_checks_the_name_on_resolution() {
    let mut scenario = three_players();
    let target = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let twin = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let winnow = add_winnow(&mut scenario);
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let mut runner = scenario.build();
    runner.cast(winnow).target_object(target).commit();
    runner.cast(murder).target_object(twin).commit();
    let hand = hand_size(&runner, P0);
    assert_eq!(runner.state().stack.len(), 2);
    resolve_without_prompts(&mut runner);
    assert_eq!(zone(&runner, twin), Zone::Graveyard);
    assert_eq!(zone(&runner, target), Zone::Battlefield);
    assert_eq!(hand_size(&runner, P0), hand + 1);
}

/// N4. CR 201.2a + CR 708.2a: face-down creatures have no name, so none of them
/// shares one.
#[test]
fn winnow_spares_a_nameless_face_down_creature() {
    let mut scenario = three_players();
    let target = scenario.add_creature(P1, "Hill Giant", 3, 3).id();
    let other = scenario.add_creature(P2, "Craw Wurm", 6, 4).id();
    let winnow = add_winnow(&mut scenario);
    let mut runner = scenario.build();
    for id in [target, other] {
        let object = runner
            .state_mut()
            .objects
            .get_mut(&id)
            .expect("the creature exists");
        apply_face_down_creature_characteristics(object, &FaceDownProfile::vanilla_2_2());
        assert!(object.name.is_empty());
    }
    runner.cast(winnow).target_object(target).commit();
    let hand = hand_size(&runner, P0);
    resolve_without_prompts(&mut runner);
    assert_eq!(zone(&runner, target), Zone::Battlefield);
    assert_eq!(hand_size(&runner, P0), hand + 1);
}

// --- Henry Wu, InGen Geneticist -------------------------------------------

fn henry_board() -> GameScenario {
    let mut scenario = three_players();
    scenario
        .add_creature(P0, "Henry Wu, InGen Geneticist", 1, 4)
        .with_subtypes(vec!["Human", "Scientist"])
        .as_legendary()
        .from_oracle_text(HENRY_WU);
    scenario.with_library_top(P0, &["Swamp", "Swamp", "Swamp", "Swamp"]);
    scenario
}

/// A Human, so Henry Wu gives it exploit.
fn add_vanguard(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_to_hand(P0, "Elite Vanguard", 2, 1)
        .with_subtypes(vec!["Human", "Soldier"])
        .id()
}

/// Cast `exploiter`, sacrifice `victim` to its exploit ability, and finish
/// resolving. Returns the number of cards P0 drew.
fn exploit(runner: &mut GameRunner, exploiter: ObjectId, victim: ObjectId) -> i64 {
    let outcome = runner
        .cast(exploiter)
        .target_object(victim)
        .accept_optional()
        .effect_zone(&[victim])
        .resolve();
    let drawn = outcome.hand_drawn(P0);
    let exploits = outcome
        .events()
        .iter()
        .filter(|event| {
            matches!(event, GameEvent::CreatureExploited { sacrificed, .. } if *sacrificed == victim)
        })
        .count();
    assert_eq!(exploits, 1, "the victim was exploited");
    assert_complete(runner);
    drawn
}

/// H1.
#[test]
fn henry_wu_makes_a_treasure_for_a_three_power_creature() {
    let mut scenario = henry_board();
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let vanguard = add_vanguard(&mut scenario);
    let mut runner = scenario.build();
    assert_eq!(exploit(&mut runner, vanguard, giant), 1);
    assert_eq!(tokens(&runner, "Treasure").len(), 1);
}

/// H2. The draw happens and the Treasure doesn't. Each prompt is checked.
#[test]
fn henry_wu_makes_no_treasure_for_a_two_power_creature() {
    let mut scenario = henry_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let vanguard = add_vanguard(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(vanguard).commit();
    let hand = hand_size(&runner, P0);

    pass_to_prompt(&mut runner);
    let WaitingFor::TriggerTargetSelection {
        player,
        target_slots,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "exploit must offer the creatures to sacrifice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(target_slots.len(), 1);
    for creature in [bears, vanguard] {
        assert!(target_slots[0]
            .legal_targets
            .contains(&TargetRef::Object(creature)));
    }
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(bears)),
        })
        .expect("Grizzly Bears can be chosen");

    pass_to_prompt(&mut runner);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::OptionalEffectChoice { player, .. } if player == P0),
        "exploit is optional, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("P0 may sacrifice");

    resolve_without_prompts(&mut runner);
    assert_eq!(zone(&runner, bears), Zone::Graveyard);
    assert_eq!(hand_size(&runner, P0), hand + 1);
    assert!(tokens(&runner, "Treasure").is_empty());
}

/// H3. CR 608.2h: the power is the one it had on the battlefield, counters
/// included.
#[test]
fn henry_wu_counts_a_plus_counter_on_the_exploited_creature() {
    let mut scenario = henry_board();
    let bears = scenario
        .add_creature(P0, "Grizzly Bears", 2, 2)
        .with_plus_counters(1)
        .id();
    let vanguard = add_vanguard(&mut scenario);
    let mut runner = scenario.build();
    assert_eq!(exploit(&mut runner, vanguard, bears), 1);
    assert_eq!(tokens(&runner, "Treasure").len(), 1);
}

/// CR 608.2h: a -1/-1 counter leaves a printed 3/3 with power 2.
#[test]
fn henry_wu_counts_a_minus_counter_on_the_exploited_creature() {
    let mut scenario = henry_board();
    let giant = scenario
        .add_creature(P0, "Hill Giant", 3, 3)
        .with_minus_counters(1)
        .id();
    let vanguard = add_vanguard(&mut scenario);
    let mut runner = scenario.build();
    assert_eq!(exploit(&mut runner, vanguard, giant), 1);
    assert!(tokens(&runner, "Treasure").is_empty());
}

/// CR 608.2h: an until-end-of-turn power bonus counts too.
#[test]
fn henry_wu_counts_a_pumped_exploited_creature() {
    let mut scenario = henry_board();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let growth = scenario
        .add_spell_to_hand_from_oracle(P0, "Giant Growth", true, GIANT_GROWTH)
        .id();
    let vanguard = add_vanguard(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(growth).target_object(bears).commit();
    resolve_without_prompts(&mut runner);
    assert_eq!(power(&runner, bears), Some(5));
    assert_eq!(exploit(&mut runner, vanguard, bears), 1);
    assert_eq!(tokens(&runner, "Treasure").len(), 1);
}

/// H4. A Human victim doesn't trigger Henry Wu at all (ruling).
#[test]
fn henry_wu_ignores_an_exploited_human() {
    let mut scenario = henry_board();
    let guard = scenario
        .add_creature(P0, "Trokin High Guard", 3, 3)
        .with_subtypes(vec!["Human", "Knight"])
        .id();
    let vanguard = add_vanguard(&mut scenario);
    let mut runner = scenario.build();
    assert_eq!(exploit(&mut runner, vanguard, guard), 0);
    assert!(tokens(&runner, "Treasure").is_empty());
}

/// H5. The creature needn't reach a graveyard.
#[test]
fn henry_wu_reads_a_creature_exiled_by_rest_in_peace() {
    let mut scenario = henry_board();
    scenario.add_enchantment_from_oracle(P1, "Rest in Peace", REST_IN_PEACE);
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let vanguard = add_vanguard(&mut scenario);
    let mut runner = scenario.build();
    assert_eq!(exploit(&mut runner, vanguard, giant), 1);
    assert_eq!(zone(&runner, giant), Zone::Exile);
    assert_eq!(tokens(&runner, "Treasure").len(), 1);
}

/// H6. CR 111.7: a token has ceased to exist by the time the trigger resolves.
#[test]
fn henry_wu_reads_an_exploited_token() {
    let mut scenario = henry_board();
    let thragtusk = scenario
        .add_creature_from_oracle(P0, "Thragtusk", 5, 3, THRAGTUSK)
        .id();
    let murder = scenario
        .add_spell_to_hand_from_oracle(P0, "Murder", true, MURDER)
        .id();
    let vanguard = add_vanguard(&mut scenario);
    let mut runner = scenario.build();
    runner.cast(murder).target_object(thragtusk).commit();
    resolve_without_prompts(&mut runner);
    let beasts = tokens(&runner, "Beast");
    assert_eq!(beasts.len(), 1);
    let beast = beasts[0];
    assert_eq!(power(&runner, beast), Some(3));
    assert_eq!(exploit(&mut runner, vanguard, beast), 1);
    assert!(!runner.state().objects.contains_key(&beast));
    assert_eq!(tokens(&runner, "Treasure").len(), 1);
}

/// Each trigger reads its own exploit event.
#[test]
fn henry_wu_reads_each_exploit_separately() {
    let mut scenario = henry_board();
    let giant = scenario.add_creature(P0, "Hill Giant", 3, 3).id();
    let bears = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let first = add_vanguard(&mut scenario);
    let second = add_vanguard(&mut scenario);
    let mut runner = scenario.build();
    assert_eq!(exploit(&mut runner, first, giant), 1);
    assert_eq!(tokens(&runner, "Treasure").len(), 1);
    assert_eq!(exploit(&mut runner, second, bears), 1);
    assert_eq!(tokens(&runner, "Treasure").len(), 1);
}

/// CR 702.110b: a creature that exploits itself is also the exploited creature.
#[test]
fn henry_wu_reads_a_creature_that_exploits_itself() {
    let mut scenario = henry_board();
    let gravecaller = scenario
        .add_creature_to_hand(P0, "Rakshasa Gravecaller", 3, 6)
        .with_subtypes(vec!["Demon"])
        .from_oracle_text_with_keywords(&["Exploit"], RAKSHASA_GRAVECALLER)
        .id();
    let mut runner = scenario.build();
    assert_eq!(exploit(&mut runner, gravecaller, gravecaller), 1);
    assert_eq!(zone(&runner, gravecaller), Zone::Graveyard);
    assert_eq!(tokens(&runner, "Treasure").len(), 1);
}
