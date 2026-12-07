//! Bitter Work — "Whenever you attack a player with one or more creatures with
//! power 4 or greater, draw a card."
//!
//! CR 508.3e + CR 603.2c: the head names an attacked PLAYER, so a
//! creature sent only at a planeswalker neither satisfies it nor lends its
//! power to another attacker's qualifier, and the per-attacker filter is
//! "power 4 or greater" (a 3-power creature does not qualify). "One or more"
//! needs no batch flag: CR 508.3e's event occurs once per attacked player no
//! matter how many creatures attacked them, so two qualifying attackers on the
//! same player draw once while two attacked players draw once each.
//!
//! Akiri, Fearless Voyager ("...with one or more equipped creatures") is the
//! same shape, so the parser test in
//! `phase-parser/src/parser/oracle_trigger_tests.rs` covers both cards; these
//! tests exercise the shared trigger.

use crate::support::shared_card_db;
use engine::game::combat::AttackTarget;
use engine::game::game_object::AttachTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{AttachmentKind, Effect, FilterProp, TargetFilter};
use engine::types::card_type::CoreType;
use engine::types::format::FormatConfig;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::{AttackTargetFilter, TriggerMode};
use engine::types::zones::Zone;

const P2: PlayerId = PlayerId(2);

/// The card's complete printed Oracle text, not the trigger sentence alone: the
/// Exhaust ability it also prints must survive parsing for this fixture to
/// describe the printed card.
const BITTER_WORK: &str = "Whenever you attack a player with one or more creatures with power 4 or greater, draw a card.\nExhaust — {4}: Earthbend 4. Activate only during your turn. (Target land you control becomes a 0/0 creature with haste that's still a land. Put four +1/+1 counters on it. When it dies or is exiled, return it to the battlefield tapped. Activate each exhaust ability only once.)";

/// Jace Beleren's printed Oracle text, verbatim from the card data.
const JACE_BELEREN: &str =
    "[+2]: Each player draws a card.\n[−1]: Target player draws a card.\n[−10]: Target player mills twenty cards.";

/// Number of cards in `player`'s hand right now.
fn hand_size(runner: &GameRunner, player: PlayerId) -> usize {
    runner
        .state()
        .players
        .iter()
        .find(|p| p.id == player)
        .map(|p| p.hand.len())
        .unwrap_or(0)
}

/// Reach guard for the negative rows (oracle-parser skill §9a): the same Oracle
/// text the scenario parses must produce a `YouAttack` trigger bound to the
/// attacked PLAYER, with the power-4 rider attached and WITHOUT the
/// whole-declaration batch flag. Without this, a regression that drops the head
/// to `Unknown`, loses the destination filter, or re-adds `batched` would let a
/// "does not draw" assertion pass vacuously.
fn assert_trigger_parsed() {
    let parsed = engine::parser::oracle::parse_oracle_text(
        BITTER_WORK,
        "Bitter Work",
        &[],
        &["Enchantment".to_string()],
        &[],
    );
    let trigger = parsed
        .triggers
        .iter()
        .find(|trigger| trigger.mode == TriggerMode::YouAttack)
        .unwrap_or_else(|| panic!("Bitter Work must keep a YouAttack trigger: {parsed:?}"));
    assert_eq!(
        trigger.attack_target_filter,
        Some(AttackTargetFilter::Player),
        "CR 508.3e: the attacked-player object must bind"
    );
    assert!(
        !trigger.batched,
        "CR 508.3e: the per-player fan-out is the \"one or more\" ceiling; `batched` \
         would collapse two attacked players into one firing"
    );
    assert!(
        trigger.valid_card.is_some(),
        "the power-4 rider must survive as the per-attacker gate"
    );
    assert!(
        trigger.valid_target.is_none(),
        "CR 508.3e: the event is \"one or more creatures the first player controls\", \
         so the tail must keep the own-controller gate rather than the player \
         pass-through that unscoped \"one or more creatures attack\" heads use"
    );
}

struct Board {
    runner: GameRunner,
    attackers: Vec<ObjectId>,
    /// P1's planeswalker, when the scenario has one.
    planeswalker: Option<ObjectId>,
}

/// Bitter Work on P0's battlefield plus P0 creatures with the given
/// power/toughness, and optionally a P1 planeswalker to attack instead of the
/// player. P0 is the active player, ready to declare attackers.
fn setup(power_and_toughness: &[(i32, i32)], with_planeswalker: bool) -> Board {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Mountain", "Mountain"]);
    scenario.add_enchantment_from_oracle(P0, "Bitter Work", BITTER_WORK);
    let planeswalker = with_planeswalker.then(|| {
        scenario
            .add_planeswalker_from_oracle(P1, "Jace Beleren", "Jace", 3, JACE_BELEREN)
            .id()
    });
    let attackers = power_and_toughness
        .iter()
        .enumerate()
        .map(|(index, (power, toughness))| {
            scenario
                .add_creature(P0, &format!("Attacker {index}"), *power, *toughness)
                .id()
        })
        .collect();
    let mut runner = scenario.build();
    runner.state_mut().active_player = P0;
    Board {
        runner,
        attackers,
        planeswalker,
    }
}

/// Declare `attacks` and let the attack triggers settle.
fn attack(runner: &mut GameRunner, attacks: &[(ObjectId, AttackTarget)]) {
    runner.pass_both_players();
    runner
        .declare_attackers(attacks)
        .expect("attackers are declared");
    runner.advance_until_stack_empty();
}

/// Bitter Work's Oracle rider "with power 4 or greater" admits a 4-power
/// attacker; CR 508.3e supplies the attacked-player event.
#[test]
fn power_four_attacker_draws() {
    let board = setup(&[(4, 4)], false);
    let mut runner = board.runner;
    let before = hand_size(&runner, P0);

    attack(
        &mut runner,
        &board
            .attackers
            .iter()
            .map(|id| (*id, AttackTarget::Player(P1)))
            .collect::<Vec<_>>(),
    );

    assert_eq!(
        hand_size(&runner, P0),
        before + 1,
        "Bitter Work must draw for a 4-power attacker"
    );
}

/// Bitter Work's Oracle rider "power 4 or greater" rejects a 3-power attacker
/// (CR 508.3e supplies the attacked-player event). The
/// reach guard keeps this negative from passing vacuously if the head regresses
/// to `Unknown`.
#[test]
fn power_three_attacker_does_not_draw() {
    assert_trigger_parsed();
    let board = setup(&[(3, 3)], false);
    let mut runner = board.runner;
    let before = hand_size(&runner, P0);

    attack(
        &mut runner,
        &board
            .attackers
            .iter()
            .map(|id| (*id, AttackTarget::Player(P1)))
            .collect::<Vec<_>>(),
    );

    assert_eq!(
        hand_size(&runner, P0),
        before,
        "Bitter Work must not draw for a 3-power attacker"
    );
}

/// CR 508.3e + CR 603.2c: the attack event occurs once for the attacked player
/// no matter how many creatures attacked them, so two qualifying attackers on
/// the same player draw once.
#[test]
fn two_qualifying_attackers_draw_once() {
    let board = setup(&[(4, 4), (5, 5)], false);
    let mut runner = board.runner;
    let before = hand_size(&runner, P0);

    attack(
        &mut runner,
        &board
            .attackers
            .iter()
            .map(|id| (*id, AttackTarget::Player(P1)))
            .collect::<Vec<_>>(),
    );

    assert_eq!(
        hand_size(&runner, P0),
        before + 1,
        "two qualifying attackers on one player are a single CR 508.3e occurrence"
    );
}

/// CR 508.3e: the head is "you attack a PLAYER" — an attack directed only at a
/// planeswalker is not a player attack, even with a qualifying 4-power
/// attacker. The reach guard proves the trigger parsed.
#[test]
fn planeswalker_only_attack_does_not_draw() {
    assert_trigger_parsed();
    let board = setup(&[(4, 4)], true);
    let mut runner = board.runner;
    let walker = board.planeswalker.expect("scenario has a planeswalker");
    let before = hand_size(&runner, P0);

    attack(
        &mut runner,
        &[(board.attackers[0], AttackTarget::Planeswalker(walker))],
    );

    assert_eq!(
        hand_size(&runner, P0),
        before,
        "an attack directed at a planeswalker is not an attack on a player"
    );
}

/// CR 508.3e + CR 603.2c: the trigger event is the attack on the PLAYER, and
/// the per-attacker filter applies to the creatures attacking THAT player, so a
/// 4-power creature sent at the planeswalker does not qualify the attack even
/// while a 3-power creature attacks the player. The reach guard proves the
/// trigger parsed.
#[test]
fn planeswalker_attacker_does_not_qualify_the_player_attack() {
    assert_trigger_parsed();
    let board = setup(&[(4, 4), (3, 3)], true);
    let mut runner = board.runner;
    let walker = board.planeswalker.expect("scenario has a planeswalker");
    let before = hand_size(&runner, P0);

    attack(
        &mut runner,
        &[
            (board.attackers[0], AttackTarget::Planeswalker(walker)),
            (board.attackers[1], AttackTarget::Player(P1)),
        ],
    );

    assert_eq!(
        hand_size(&runner, P0),
        before,
        "the 4-power attacker is not attacking the player, so nothing qualifies"
    );
}

/// CR 508.3e + CR 603.2c: attacking two players in one declaration is two
/// occurrences, so the ability triggers once for EACH attacked player. The
/// whole-declaration batch (`batched`) collapses them into one firing and draws
/// once; the Akiri ruling states the required shape ("you draw just one card
/// per player you attack ... no matter how many equipped creatures you attack
/// them with beyond the first").
#[test]
fn two_attacked_players_draw_once_each() {
    assert_trigger_parsed();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Mountain", "Mountain"]);
    scenario.add_enchantment_from_oracle(P0, "Bitter Work", BITTER_WORK);
    let lane_p1 = scenario.add_creature(P0, "P1 lane", 4, 4).id();
    let lane_p2 = scenario.add_creature(P0, "P2 lane", 5, 5).id();
    let mut runner = scenario.build();
    let before = hand_size(&runner, P0);

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (lane_p1, AttackTarget::Player(P1)),
            (lane_p2, AttackTarget::Player(P2)),
        ])
        .expect("attackers are declared");
    runner.advance_until_stack_empty();

    assert_eq!(
        hand_size(&runner, P0),
        before + 2,
        "one firing per attacked player: the P1 lane and the P2 lane each draw once"
    );
}

/// CR 508.3e: the rider is evaluated per ATTACKED PLAYER, not against the union
/// of the declaration's attackers. A 4-power attacker on the P1 lane qualifies
/// that occurrence while a 3-power attacker on the P2 lane does not, so the
/// ability draws exactly once — not zero (a non-qualifying lane suppressing the
/// whole declaration) and not two (the rider read as a whole-declaration
/// aggregate). This is the two-player analogue of
/// `planeswalker_attacker_does_not_qualify_the_player_attack`.
#[test]
fn nonqualifying_lane_does_not_suppress_the_qualifying_lane() {
    assert_trigger_parsed();
    let mut scenario = GameScenario::new_n_player(3, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Mountain", "Mountain"]);
    scenario.add_enchantment_from_oracle(P0, "Bitter Work", BITTER_WORK);
    let qualifying = scenario.add_creature(P0, "P1 lane", 4, 4).id();
    let small = scenario.add_creature(P0, "P2 lane", 3, 3).id();
    let mut runner = scenario.build();
    let before = hand_size(&runner, P0);

    runner.advance_to_combat();
    runner
        .declare_attackers(&[
            (qualifying, AttackTarget::Player(P1)),
            (small, AttackTarget::Player(P2)),
        ])
        .expect("attackers are declared");
    runner.advance_until_stack_empty();

    assert_eq!(
        hand_size(&runner, P0),
        before + 1,
        "only the P1 lane holds a 4-power attacker, so exactly one occurrence qualifies"
    );
}

/// CR 508.3e + CR 805.10b: a Two-Headed Giant board with Bitter Work on P0's
/// side, one P0 attacker and one teammate (P1) attacker, both able to attack
/// P2 — the active team declares one combined attack.
fn two_headed_giant_board(own_power: i32, teammate_power: i32) -> (GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_with_format(FormatConfig::two_headed_giant(), 4, 42);
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Mountain", "Mountain"]);
    scenario.add_enchantment_from_oracle(P0, "Bitter Work", BITTER_WORK);
    let own = scenario
        .add_creature(P0, "P0 attacker", own_power, own_power)
        .id();
    let teammate = scenario
        .add_creature(P1, "P1 attacker", teammate_power, teammate_power)
        .id();
    let mut runner = scenario.build();
    runner.advance_to_combat();
    (runner, own, teammate)
}

/// Declare the team's combined attack with the requested submission order and
/// return how many cards P0 drew. CR 805.10b makes both arrays the same
/// declaration rules-wise; only the entry order differs, so a gate that reads
/// the declaration's first attacker changes result between the two calls.
fn two_headed_giant_attack_draws(
    own_power: i32,
    teammate_power: i32,
    teammate_first: bool,
) -> usize {
    let (mut runner, own, teammate) = two_headed_giant_board(own_power, teammate_power);
    let before = hand_size(&runner, P0);
    let own_attack = (own, AttackTarget::Player(P2));
    let teammate_attack = (teammate, AttackTarget::Player(P2));
    let declaration = if teammate_first {
        [teammate_attack, own_attack]
    } else {
        [own_attack, teammate_attack]
    };

    runner
        .declare_attackers(&declaration)
        .expect("CR 805.10b: one combined team attack on P2 is legal");
    runner.advance_until_stack_empty();

    hand_size(&runner, P0) - before
}

/// CR 508.3e + CR 109.5: the trigger reads "you attack", and "you" is the
/// source's controller — the rule's event is "one or more creatures THE FIRST
/// PLAYER CONTROLS are declared as attackers attacking the second player".
/// Under shared team turns each active-team player is an attacking player
/// (CR 805.10a) and one declaration holds both teammates' creatures
/// (CR 805.10b), but the condition still names the creatures ONE player
/// controls, so a teammate's 4-power attacker must not qualify Bitter Work.
/// Both submission orders must agree: a gate that reads the declaration's first
/// attacker admits the declaration when P0's own creature is submitted first,
/// so the teammate's 4-power creature supplies the qualifier and it draws.
#[test]
fn two_headed_giant_teammate_attacker_does_not_qualify() {
    assert_trigger_parsed();
    for teammate_first in [false, true] {
        assert_eq!(
            two_headed_giant_attack_draws(3, 4, teammate_first),
            0,
            "the teammate's 4-power creature is not a creature P0 controls \
             (teammate_first={teammate_first})"
        );
    }
}

/// CR 508.3e + CR 805.10b: P0's own 4-power creature qualifies in BOTH
/// submission orders. A gate that reads the declaration's first attacker
/// suppresses the draw when the teammate's 3-power creature is submitted first.
#[test]
fn two_headed_giant_own_qualifying_attacker_draws_in_either_order() {
    assert_trigger_parsed();
    for teammate_first in [false, true] {
        assert_eq!(
            two_headed_giant_attack_draws(4, 3, teammate_first),
            1,
            "P0's own 4-power attacker qualifies regardless of submission order \
             (teammate_first={teammate_first})"
        );
    }
}

/// CR 707.2 + CR 301.5a: the printed witness for the equipped-attacker rider.
/// P0 casts Machine God's Effigy, whose as-enters copy exception makes it a
/// noncreature artifact that copies P1's Akiri, Fearless Voyager — so P0 holds
/// Akiri's copied attack trigger on an artifact it never printed. Bludgeon
/// Brawl then makes that unattached artifact an Equipment. The attacker is
/// P0's Grizzly Bears, and the caller attaches Bonesplitter.
///
/// The donor is P1's, not P0's: the copy keeps Akiri's name and supertypes, and
/// with two legendary permanents named Akiri under one controller, CR 704.5j
/// would make P0 keep one and put the other into its owner's graveyard before
/// combat.
fn printed_akiri_equipment_board() -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["Mountain", "Mountain"]);
    let donor = scenario.add_real_card(P1, "Akiri, Fearless Voyager", Zone::Battlefield, db);
    scenario.add_real_card(P0, "Bludgeon Brawl", Zone::Battlefield, db);
    let effigy = scenario.add_real_card(P0, "Machine God's Effigy", Zone::Hand, db);
    let bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    let bonesplitter = scenario.add_real_card(P0, "Bonesplitter", Zone::Battlefield, db);
    // {4} for Machine God's Effigy, {1} for Bonesplitter's printed Equip.
    scenario.with_mana_pool(P0, colorless_mana(5));
    let mut runner = scenario.build();
    runner
        .cast(effigy)
        .replacement_choice(0)
        .copy_target(donor)
        .resolve();
    (runner, effigy, bears, bonesplitter)
}

/// Reach guard for both printed rows: the board really reached the shape under
/// test — Akiri's trigger resident on a copied, unattached noncreature artifact
/// that Bludgeon Brawl has made an Equipment. Without it a "does not draw" row
/// could pass on a board where the copy or the continuous effect never
/// happened.
fn assert_copied_akiri_equipment(runner: &GameRunner, effigy: ObjectId) {
    let copied = &runner.state().objects[&effigy];
    assert_eq!(
        copied.name, "Akiri, Fearless Voyager",
        "CR 707.2: the Effigy must be a copy of Akiri"
    );
    assert!(
        !copied.card_types.core_types.contains(&CoreType::Creature),
        "the Effigy copy exception makes it an artifact, not a creature"
    );
    assert!(
        copied
            .card_types
            .subtypes
            .iter()
            .any(|subtype| subtype == "Equipment"),
        "Bludgeon Brawl must make the noncreature artifact an Equipment"
    );
    assert!(
        copied
            .trigger_definitions
            .as_slice()
            .iter()
            .any(|entry| entry.definition.mode == TriggerMode::YouAttack),
        "CR 707.2: the copy must carry Akiri's attack trigger"
    );
    assert!(
        copied.attached_to.is_none(),
        "CR 301.5a: the trigger's source is unattached; only the ATTACKER's \
         Equipment may satisfy the rider"
    );
}

/// `count` colorless mana units, enough for a generic cost.
fn colorless_mana(count: usize) -> Vec<ManaUnit> {
    let unit = ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]);
    std::iter::repeat_n(unit, count).collect()
}

/// CR 701.3a + CR 301.5a: equip `equipment` to `host` through its PRINTED Equip
/// ability, so the attachment state the trigger reads is the one the production
/// activation pipeline leaves rather than one written into the state by the test.
/// The `attached_to` assertion is the reach guard: an activation that did not
/// attach would make the positive row below prove nothing.
fn equip(runner: &mut GameRunner, equipment: ObjectId, host: ObjectId) {
    let index = runner.state().objects[&equipment]
        .abilities
        .iter()
        .position(|ability| matches!(ability.effect.as_ref(), Effect::Attach { .. }))
        .expect("Bonesplitter prints an Equip ability");
    runner
        .activate(equipment, index)
        .target_object(host)
        .resolve();
    assert_eq!(
        runner.state().objects[&equipment].attached_to,
        Some(AttachTarget::Object(host)),
        "reach: the Equip ability attached the Equipment to the attacker"
    );
}

/// CR 707.2 + CR 301.5a: "equipped creatures" names creatures that have an
/// Equipment attached — not creatures equipped by this ability's own source.
/// The copied trigger lives on an unattached artifact, and the attacker carries
/// a different Equipment, so a source-relative predicate rejects it outright.
#[test]
fn printed_effigy_akiri_counts_an_attacker_equipped_by_another_source() {
    let (mut runner, effigy, bears, bonesplitter) = printed_akiri_equipment_board();
    assert_copied_akiri_equipment(&runner, effigy);
    equip(&mut runner, bonesplitter, bears);
    assert!(
        runner.state().objects[&effigy].attached_to.is_none(),
        "reach: the trigger's source stays unattached while the attacker is equipped"
    );
    let before = hand_size(&runner, P0);

    attack(&mut runner, &[(bears, AttackTarget::Player(P1))]);

    assert_eq!(
        hand_size(&runner, P0),
        before + 1,
        "the attacker has an Equipment attached, so it is an equipped creature"
    );
}

/// CR 508.3e: the DEFAULT integration database must hold the corrected parse for
/// the pinned card. A stale fixture row hands every test the old trigger even
/// once the parser is fixed, so this row reads Akiri straight from the committed
/// fixture the suite loads by default.
#[test]
fn pinned_akiri_fixture_carries_the_corrected_trigger() {
    let db = shared_card_db().expect("the committed integration card fixture is required");
    let mut scenario = GameScenario::new();
    let akiri = scenario.add_real_card(P0, "Akiri, Fearless Voyager", Zone::Battlefield, db);
    let runner = scenario.build();

    let trigger = runner.state().objects[&akiri]
        .base_trigger_definitions
        .iter()
        .find(|definition| definition.mode == TriggerMode::YouAttack)
        .unwrap_or_else(|| panic!("Akiri's pinned fixture must carry a YouAttack trigger"));
    assert_eq!(
        trigger.attack_target_filter,
        Some(AttackTargetFilter::Player),
        "CR 508.3e: the pinned row must bind the attacked player"
    );
    assert!(
        matches!(
            &trigger.valid_card,
            Some(TargetFilter::Typed(typed))
                if typed.properties.iter().any(|prop| matches!(
                    prop,
                    FilterProp::HasAttachment {
                        kind: AttachmentKind::Equipment,
                        ..
                    }
                ))
        ),
        "CR 301.5a: the pinned row must carry the equipped-attacker predicate, got {:?}",
        trigger.valid_card
    );
    assert!(
        !trigger.batched,
        "CR 508.3e: the per-attacked-player fan-out is the ceiling, not a batch"
    );
}

/// CR 707.2 + CR 301.5a: the same printed copy draws nothing when the attacker
/// carries no Equipment.
#[test]
fn printed_effigy_akiri_ignores_a_bare_attacker() {
    let (mut runner, effigy, bears, bonesplitter) = printed_akiri_equipment_board();
    assert_copied_akiri_equipment(&runner, effigy);
    // Reach guard: the Equipment exists but stays unattached, so the positive
    // row above differs from this one only in the attachment relation.
    assert!(
        runner.state().objects[&bonesplitter].attached_to.is_none(),
        "the Bonesplitter must start unattached"
    );
    let before = hand_size(&runner, P0);

    attack(&mut runner, &[(bears, AttackTarget::Player(P1))]);

    assert_eq!(
        hand_size(&runner, P0),
        before,
        "a creature with no Equipment attached is not an equipped creature"
    );
}
