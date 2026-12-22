//! "[noun] dealt damage this way would die this turn, exile it instead" after a
//! MASS damage instruction (phase-rs/phase#10962): Anger of the Gods, Crush the
//! Weak, Yamabushi's Storm, Underworld Fires, Gallifrey Falls and Draconic
//! Intervention.
//!
//! CR 608.2c: "a creature dealt damage this way" names the preceding damage
//! instruction's actual recipients, so the rider installs its one-shot, end-of-turn
//! replacement (CR 614.1a, CR 514.2) on every object that was actually dealt
//! damage, whether or not that damage was lethal (the Anger of the Gods ruling:
//! "After being dealt damage, if they would die for any reason that turn, they'll
//! be exiled instead.").
//!
//! CR 109.2 + CR 614.1 (phase-rs/phase#11021 review): "a creature dealt damage
//! this way" names creatures only, so the rider's replacement carries the creature
//! noun and a planeswalker that took redirected damage (Gideon's Sacrifice) is put
//! into the graveyard at 0 loyalty rather than exiled. Underworld Fires' "a
//! permanent dealt damage this way" has no such restriction.
//!
//! Targeted "dealt damage this way" riders likewise follow the actual recipients,
//! not the announced target (phase-rs/phase#10965). Prevention can leave no
//! recipient, and redirection can change or split the recipients.
//!
//! Flame Sweep covers mass damage that spares the caster's flyers.

use engine::database::card_db::CardDatabase;
use engine::database::synthesis::synthesize_planechase;
use engine::game::combat::AttackTarget;
use engine::game::game_object::{AttachTarget, ObjectIncarnationRefExt};
use engine::game::object_reads::Reader;
use engine::game::planechase::{active_plane, PlanarDieFace};
use engine::game::printed_cards::apply_card_face_to_object;
use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::{create_object, move_to_zone};
use engine::types::ability::{Effect, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card::CardFace;
use engine::types::card_type::{CardType, CoreType};
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{
    CastingVariant, CastingVariantFace, GameRng, GameState, ReplacementChoiceKind, StackEntryKind,
    WaitingFor,
};
use engine::types::identifiers::{CardId, ObjectId, ObjectIncarnationRef};
use engine::types::keywords::{Keyword, ProtectionTarget};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::replacements::ReplacementEvent;
use engine::types::zones::Zone;

use serde_json::Value;

use crate::support::{restore, save, shared_card_db};

// Verbatim Oracle text (MTGJSON 5.3.0+20261116).
const ANGER: &str = "Anger of the Gods deals 3 damage to each creature. If a creature dealt damage this way would die this turn, exile it instead.";
const CRUSH_THE_WEAK: &str = "Crush the Weak deals 2 damage to each creature. If a creature dealt damage this way would die this turn, exile it instead.\nForetell {R} (During your turn, you may pay {2} and exile this card from your hand face down. Cast it on a later turn for its foretell cost.)";
const YAMABUSHIS_STORM: &str = "Yamabushi's Storm deals 1 damage to each creature. If a creature dealt damage this way would die this turn, exile it instead.";
const UNDERWORLD_FIRES: &str = "Underworld Fires deals 1 damage to each creature and each planeswalker. If a permanent dealt damage this way would die this turn, exile it instead.";
const TOUCH_OF_THE_VOID: &str = "Devoid (This card has no color.)\nTouch of the Void deals 3 damage to any target. If a creature dealt damage this way would die this turn, exile it instead.";
const LILIANA_OF_THE_VEIL: &str = "[+1]: Each player discards a card.\n[−2]: Target player sacrifices a creature.\n[−6]: Separate all permanents target player controls into two piles. That player sacrifices all permanents in the pile of their choice.";

// Verbatim Oracle text (Scryfall); these four cards are parser-backed here.
const PILLAR_OF_FLAME: &str = "Pillar of Flame deals 2 damage to any target. If a creature dealt damage this way would die this turn, exile it instead.";
const RED_SUNS_ZENITH: &str = "Red Sun's Zenith deals X damage to any target. If a creature dealt damage this way would die this turn, exile it instead. Shuffle Red Sun's Zenith into its owner's library.";
const YAMABUSHIS_FLAME: &str = "Yamabushi's Flame deals 3 damage to any target. If a creature dealt damage this way would die this turn, exile it instead.";
const LAKE_SILENCIO: &str = "Still Point in Time — All spells have split second. (As long as a spell with split second is on the stack, players can't cast spells or activate abilities that aren't mana abilities.)\nWhenever chaos ensues, Lake Silencio deals 6 damage to target creature an opponent controls. If a creature dealt damage this way would die this turn, exile it instead.";

fn pool(mana: &[ManaType]) -> Vec<ManaUnit> {
    mana.iter()
        .map(|mana| ManaUnit::new(*mana, ObjectId(0), false, vec![]))
        .collect()
}

fn add_mana(runner: &mut GameRunner, mana: &[ManaType]) {
    for unit in pool(mana) {
        runner
            .state_mut()
            .players
            .iter_mut()
            .find(|player| player.id == P0)
            .unwrap()
            .mana_pool
            .add(unit);
    }
}

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

/// One printed mass-damage sorcery: its name, printed mana cost, verbatim text,
/// keyword hints, the damage it deals and the mana that pays for it.
struct MassDamageSpell {
    name: &'static str,
    mana_cost: ManaCost,
    oracle: &'static str,
    keywords: &'static [&'static str],
    damage: u32,
    mana: Vec<ManaType>,
}

fn anger() -> MassDamageSpell {
    MassDamageSpell {
        name: "Anger of the Gods",
        mana_cost: cost(1, &[ManaCostShard::Red, ManaCostShard::Red]),
        oracle: ANGER,
        keywords: &[],
        damage: 3,
        mana: vec![ManaType::Red, ManaType::Red, ManaType::Colorless],
    }
}

fn crush_the_weak() -> MassDamageSpell {
    MassDamageSpell {
        name: "Crush the Weak",
        mana_cost: cost(2, &[ManaCostShard::Red]),
        oracle: CRUSH_THE_WEAK,
        keywords: &["Foretell"],
        damage: 2,
        mana: vec![ManaType::Red, ManaType::Colorless, ManaType::Colorless],
    }
}

fn yamabushis_storm() -> MassDamageSpell {
    MassDamageSpell {
        name: "Yamabushi's Storm",
        mana_cost: cost(1, &[ManaCostShard::Red]),
        oracle: YAMABUSHIS_STORM,
        keywords: &[],
        damage: 1,
        mana: vec![ManaType::Red, ManaType::Colorless],
    }
}

/// CR 608.2c + CR 614.1a: a board with one lethally damaged creature, one
/// survivor and a Murder in P0's hand, after the spell resolved.
struct ResolvedMassDamage {
    runner: GameRunner,
    lethal: ObjectId,
    survivor: ObjectId,
    murder: ObjectId,
}

/// Cast `spell` (P0, from hand, through the production cast pipeline) with a
/// toughness-`damage` creature controlled by P1 and a toughness-`damage + 1`
/// survivor controlled by P0.
fn cast_mass_damage(spell: &MassDamageSpell) -> ResolvedMassDamage {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let lethal = scenario
        .add_creature(P1, "Lethal Victim", 1, spell.damage as i32)
        .id();
    let survivor = scenario
        .add_creature(P0, "Sturdy Survivor", 1, spell.damage as i32 + 1)
        .id();
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    scenario.with_mana_pool(P0, pool(&spell.mana));
    let card = scenario
        .add_spell_to_hand(P0, spell.name, false)
        .with_mana_cost(spell.mana_cost.clone())
        .from_oracle_text_with_keywords(spell.keywords, spell.oracle)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(card).resolve();
    let events = outcome.events().to_vec();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "{} must finish resolving: {:?}",
        spell.name,
        outcome.final_waiting_for()
    );
    assert!(runner.state().stack.is_empty());
    // Reach-guard: the damage happened to both creatures before the rider is
    // consulted, so the survivor assertions below are not vacuous.
    for victim in [lethal, survivor] {
        assert!(
            events.iter().any(|event| matches!(
                event,
                GameEvent::DamageDealt {
                    source_id,
                    target: TargetRef::Object(target),
                    amount,
                    ..
                } if *source_id == card && *target == victim && *amount == spell.damage
            )),
            "{} must deal {} damage to {victim:?}",
            spell.name,
            spell.damage
        );
    }
    ResolvedMassDamage {
        runner,
        lethal,
        survivor,
        murder,
    }
}

/// CR 608.2c + CR 120.3e + CR 704.5g + CR 614.1a: Anger of the Gods exiles every
/// creature it dealt lethal damage to, whoever controls it.
#[test]
fn anger_exiles_each_lethally_damaged_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let opposing = scenario.add_creature(P1, "Opposing Three", 1, 3).id();
    let own = scenario.add_creature(P0, "Own Two", 1, 2).id();
    let bystander = scenario.add_creature(P1, "Sturdy Four", 1, 4).id();
    scenario.with_mana_pool(P0, pool(&anger().mana));
    let card = scenario
        .add_spell_to_hand(P0, "Anger of the Gods", false)
        .with_mana_cost(anger().mana_cost)
        .from_oracle_text(ANGER)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(card).resolve();

    for victim in [opposing, own, bystander] {
        assert!(
            outcome.events().iter().any(|event| matches!(
                event,
                GameEvent::DamageDealt {
                    target: TargetRef::Object(target),
                    amount: 3,
                    ..
                } if *target == victim
            )),
            "reach-guard: Anger must deal 3 damage to {victim:?}"
        );
    }
    outcome.assert_zone(&[opposing, own], Zone::Exile);
    assert_eq!(outcome.state().objects[&bystander].zone, Zone::Battlefield);
    assert_eq!(
        outcome.state().objects[&bystander].damage_marked(Reader::Outside),
        3
    );
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(outcome.state().stack.is_empty());
}

/// CR 608.2c: an empty population completes cleanly. A COMPLETION row (it also
/// passes at base): the empty damaged set must not leave the resolution hanging
/// or shadow a later creature, which is a new object (CR 400.7).
#[test]
fn anger_on_an_empty_battlefield_completes_cleanly() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let late = scenario
        .add_creature_to_hand(P1, "Late Creature", 2, 2)
        .id();
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    scenario.with_mana_pool(P0, pool(&anger().mana));
    let card = scenario
        .add_spell_to_hand(P0, "Anger of the Gods", false)
        .with_mana_cost(anger().mana_cost)
        .from_oracle_text(ANGER)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(card).resolve();
    assert!(!outcome
        .events()
        .iter()
        .any(|event| matches!(event, GameEvent::DamageDealt { .. })));
    outcome.assert_zone(&[card], Zone::Graveyard);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(runner.state().stack.is_empty());

    let mut events = Vec::new();
    move_to_zone(runner.state_mut(), late, Zone::Battlefield, &mut events);
    add_mana(
        &mut runner,
        &[ManaType::Black, ManaType::Black, ManaType::Colorless],
    );
    runner.cast(murder).target_object(late).resolve();
    assert_eq!(runner.state().objects[&late].zone, Zone::Graveyard);
}

/// CR 608.2c + CR 614.1a: the same rider on the printed Anger of the Gods, Crush
/// the Weak and Yamabushi's Storm.
#[test]
fn die_exile_rider_exiles_for_each_printed_mass_damage_spell() {
    for spell in [anger(), crush_the_weak(), yamabushis_storm()] {
        let board = cast_mass_damage(&spell);
        assert_eq!(
            board.runner.state().objects[&board.lethal].zone,
            Zone::Exile,
            "{}: the lethally damaged creature is exiled",
            spell.name
        );
        let survivor = &board.runner.state().objects[&board.survivor];
        assert_eq!(survivor.zone, Zone::Battlefield, "{}", spell.name);
        assert_eq!(
            survivor.damage_marked(Reader::Outside),
            spell.damage,
            "{}",
            spell.name
        );
    }
}

/// CR 614.1a + CR 700.4: ruling for Anger of the Gods and Crush the Weak:
/// creatures need not be dealt lethal damage to be exiled; after being dealt
/// damage, if they would die for any reason that turn, they are exiled instead.
#[test]
fn a_damaged_survivor_that_dies_later_this_turn_is_exiled() {
    for spell in [anger(), crush_the_weak()] {
        let mut board = cast_mass_damage(&spell);
        add_mana(
            &mut board.runner,
            &[ManaType::Black, ManaType::Black, ManaType::Colorless],
        );
        board
            .runner
            .cast(board.murder)
            .target_object(board.survivor)
            .resolve();
        assert_eq!(
            board.runner.state().objects[&board.survivor].zone,
            Zone::Exile,
            "{}: a damaged survivor destroyed later this turn is exiled instead",
            spell.name
        );
        assert_eq!(
            board.runner.state().objects[&board.lethal].zone,
            Zone::Exile
        );
    }
}

/// CR 615.6 + CR 702.16e: a creature that was NOT dealt damage (protection from
/// red prevents all of it) is not in the damaged set, so it dies normally later.
/// Reach-guard: the unprotected creature of the same cast is exiled, proving the
/// rider and the damaged-set publication both fired.
#[test]
fn a_creature_not_dealt_damage_is_not_exiled() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let protected = scenario
        .add_creature(P1, "Protected Creature", 1, 2)
        .with_keyword(Keyword::Protection(ProtectionTarget::Color(ManaColor::Red)))
        .id();
    let unprotected = scenario.add_creature(P1, "Unprotected Creature", 1, 2).id();
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    scenario.with_mana_pool(P0, pool(&anger().mana));
    let card = scenario
        .add_spell_to_hand(P0, "Anger of the Gods", false)
        .with_mana_cost(anger().mana_cost)
        .from_oracle_text(ANGER)
        .id();
    let mut runner = scenario.build();

    runner.cast(card).resolve();
    assert_eq!(
        runner.state().objects[&unprotected].zone,
        Zone::Exile,
        "reach-guard: the unprotected creature was dealt damage and exiled"
    );
    assert_eq!(
        runner.state().objects[&protected].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(runner.state().objects[&protected].zone, Zone::Battlefield);

    add_mana(
        &mut runner,
        &[ManaType::Black, ManaType::Black, ManaType::Colorless],
    );
    runner.cast(murder).target_object(protected).resolve();
    assert_eq!(
        runner.state().objects[&protected].zone,
        Zone::Graveyard,
        "a creature never dealt damage is not named by 'dealt damage this way'"
    );
}

/// CR 400.7: a creature that enters after the spell resolved is a new object the
/// anaphor never named. Reach-guard: the creature damaged by the same Anger is
/// exiled.
#[test]
fn a_creature_entering_after_the_spell_is_not_exiled_by_it() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let damaged = scenario.add_creature(P1, "Damaged Creature", 1, 3).id();
    let late = scenario
        .add_creature_to_hand(P1, "Late Creature", 2, 2)
        .id();
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    scenario.with_mana_pool(P0, pool(&anger().mana));
    let card = scenario
        .add_spell_to_hand(P0, "Anger of the Gods", false)
        .with_mana_cost(anger().mana_cost)
        .from_oracle_text(ANGER)
        .id();
    let mut runner = scenario.build();

    runner.cast(card).resolve();
    assert_eq!(
        runner.state().objects[&damaged].zone,
        Zone::Exile,
        "reach-guard: the damaged creature was exiled"
    );
    let mut events = Vec::new();
    move_to_zone(runner.state_mut(), late, Zone::Battlefield, &mut events);
    add_mana(
        &mut runner,
        &[ManaType::Black, ManaType::Black, ManaType::Colorless],
    );
    runner.cast(murder).target_object(late).resolve();
    assert_eq!(runner.state().objects[&late].zone, Zone::Graveyard);
}

/// CR 120.3c + CR 704.5i + CR 614.1a: Underworld Fires' set covers a creature
/// AND a planeswalker; a loyalty-1 planeswalker loses its last counter and is
/// exiled instead of going to the graveyard (ruling: "Creatures and
/// planeswalkers don't necessarily have to be dealt lethal damage ... to be
/// exiled").
#[test]
fn underworld_fires_exiles_creature_and_planeswalker() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let creature = scenario.add_creature(P1, "One Toughness", 1, 1).id();
    let walker = scenario
        .add_planeswalker_from_oracle(P1, "Liliana of the Veil", "Liliana", 1, LILIANA_OF_THE_VEIL)
        .id();
    let artifact = scenario
        .add_creature(P1, "Undamaged Artifact", 0, 0)
        .as_artifact()
        .id();
    scenario.with_mana_pool(P0, pool(&[ManaType::Red, ManaType::Colorless]));
    let card = scenario
        .add_spell_to_hand(P0, "Underworld Fires", false)
        .with_mana_cost(cost(1, &[ManaCostShard::Red]))
        .from_oracle_text(UNDERWORLD_FIRES)
        .id();
    let mut runner = scenario.build();

    let outcome = runner.cast(card).resolve();

    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt {
                target: TargetRef::Object(target),
                amount: 1,
                ..
            } if *target == walker
        )),
        "reach-guard: the planeswalker was dealt 1 damage"
    );
    outcome.assert_zone(&[creature, walker], Zone::Exile);
    assert_eq!(outcome.state().objects[&artifact].zone, Zone::Battlefield);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

#[test]
fn flame_sweep_spares_only_flyers_controlled_by_the_caster() {
    const FLAME_SWEEP: &str =
        "Flame Sweep deals 2 damage to each creature except for creatures you control with flying.";

    // The spell also resolves when every creature is exempt (CR 608.2b and CR 115.10a).
    for mixed_board in [true, false] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let friendly_flyer = scenario
            .add_creature(P0, "Friendly Flyer", 1, 3)
            .flying()
            .id();
        let mut damaged = Vec::new();
        if mixed_board {
            damaged.push(scenario.add_creature(P0, "Friendly Ground", 1, 3).id());
            damaged.push(scenario.add_creature(P1, "Opposing Ground", 1, 3).id());
            damaged.push(
                scenario
                    .add_creature(P1, "Opposing Flyer", 1, 3)
                    .flying()
                    .id(),
            );
        }
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Flame Sweep", true, FLAME_SWEEP)
            .with_mana_cost(cost(2, &[ManaCostShard::Red]))
            .id();
        scenario.with_mana_pool(
            P0,
            pool(&[ManaType::Colorless, ManaType::Colorless, ManaType::Red]),
        );
        let mut runner = scenario.build();
        let outcome = runner.cast(spell).resolve();

        // CR 608.2n: The resolving instant finishes in the graveyard.
        outcome.assert_zone(&[spell], Zone::Graveyard);
        assert!(outcome.state().stack.is_empty());
        assert!(matches!(
            outcome.final_waiting_for(),
            WaitingFor::Priority { .. }
        ));
        // CR 109.5 + CR 120.3e: Only the caster's flyer escapes marked damage.
        outcome.assert_zone(&[friendly_flyer], Zone::Battlefield);
        assert_eq!(outcome.damage_marked(friendly_flyer), 0);
        outcome.assert_zone(&damaged, Zone::Battlefield);
        for creature in damaged {
            assert_eq!(
                outcome.damage_marked(creature),
                2,
                "{}",
                outcome.state().objects[&creature].name
            );
        }
    }
}

/// CR 514.2: the replacement ends at cleanup. A survivor destroyed the same turn
/// is exiled; a survivor of the same cast destroyed on the NEXT turn goes to the
/// graveyard.
#[test]
fn the_die_exile_replacement_expires_at_cleanup() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_library_top(P0, &["P0 cleanup fixture"; 12]);
    scenario.with_library_top(P1, &["P1 cleanup fixture"; 12]);
    let same_turn = scenario.add_creature(P1, "Survivor Same Turn", 1, 4).id();
    let next_turn = scenario.add_creature(P1, "Survivor Next Turn", 1, 4).id();
    let murder_same_turn = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    let murder_next_turn = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    scenario.with_mana_pool(P0, pool(&anger().mana));
    let card = scenario
        .add_spell_to_hand(P0, "Anger of the Gods", false)
        .with_mana_cost(anger().mana_cost)
        .from_oracle_text(ANGER)
        .id();
    let mut runner = scenario.build();

    runner.cast(card).resolve();
    for survivor in [same_turn, next_turn] {
        assert_eq!(
            runner.state().objects[&survivor].damage_marked(Reader::Outside),
            3,
            "reach-guard: Anger damaged {survivor:?} without killing it"
        );
        assert_eq!(runner.state().objects[&survivor].zone, Zone::Battlefield);
    }

    add_mana(
        &mut runner,
        &[ManaType::Black, ManaType::Black, ManaType::Colorless],
    );
    runner
        .cast(murder_same_turn)
        .target_object(same_turn)
        .resolve();
    assert_eq!(runner.state().objects[&same_turn].zone, Zone::Exile);

    let ending_turn = runner.state().turn_number;
    runner.advance_to_combat();
    runner
        .declare_attackers(&[])
        .expect("P0 declares no attackers before cleanup");
    runner.advance_to_end_step();
    assert_eq!(runner.state().phase, Phase::End);
    runner
        .act(GameAction::PassPriority)
        .expect("the active player passes the End step priority window");
    runner
        .act(GameAction::PassPriority)
        .expect("both players pass and the real cleanup step executes");
    assert!(
        runner.state().turn_number > ending_turn,
        "the End-step passes must cross the real cleanup boundary"
    );
    assert_eq!(
        runner.state().objects[&next_turn].damage_marked(Reader::Outside),
        0
    );

    runner.advance_to_phase(Phase::PreCombatMain);
    if !matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P0 }
    ) {
        runner
            .act(GameAction::PassPriority)
            .expect("the active player passes so P0 receives priority");
    }
    // CR 106.4: mana pools empty at the end of every step and phase.
    add_mana(
        &mut runner,
        &[ManaType::Black, ManaType::Black, ManaType::Colorless],
    );
    runner
        .cast(murder_next_turn)
        .target_object(next_turn)
        .resolve();
    assert_eq!(
        runner.state().objects[&next_turn].zone,
        Zone::Graveyard,
        "the replacement lapsed at cleanup (CR 514.2)"
    );
}

/// CR 118.8 + CR 202.3 + CR 601.2h + CR 608.2c + CR 614.1a: Draconic Intervention
/// exiles an instant or sorcery card from the caster's graveyard as an additional
/// cost, deals X (that card's mana value) damage to each non-Dragon creature, and
/// exiles the creatures that die. The spell then exiles itself.
#[test]
fn draconic_intervention_exiles_lethal_non_dragons_and_itself() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let draconic = scenario.add_real_card(P0, "Draconic Intervention", Zone::Hand, db);
    // Murder is an instant with mana value 3 ({1}{B}{B}); its text is not used.
    let murder = scenario.add_real_card(P0, "Murder", Zone::Graveyard, db);
    let lethal = scenario.add_creature(P1, "Three Toughness", 1, 3).id();
    let sturdy = scenario.add_creature(P0, "Five Toughness", 1, 5).id();
    let dragon = scenario.add_real_card(P1, "Shivan Dragon", Zone::Battlefield, db);
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::Red,
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();

    let outcome = runner.cast(draconic).pay_cost_with(&[murder]).resolve();

    // Reach-guard for X (independent of the die-exile rider): the toughness-5
    // creature was dealt exactly the exiled card's mana value.
    assert_eq!(
        outcome.state().objects[&sturdy].damage_marked(Reader::Outside),
        3,
        "X must equal the exiled card's mana value (3)"
    );
    assert_eq!(outcome.state().objects[&sturdy].zone, Zone::Battlefield);
    // The Dragon is not a legal recipient of "each non-Dragon creature".
    assert_eq!(
        outcome.state().objects[&dragon].damage_marked(Reader::Outside),
        0
    );
    assert_eq!(outcome.state().objects[&dragon].zone, Zone::Battlefield);
    outcome.assert_zone(&[lethal], Zone::Exile);
    outcome.assert_zone(&[murder], Zone::Exile);
    outcome.assert_zone(&[draconic], Zone::Exile);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(outcome.state().stack.is_empty());
}

/// Real Gallifrey Falls // No More with a P1 creature of toughness 2, a P0
/// creature of toughness 2, a P0 creature of toughness 2 that No More targets
/// when fused, and a P1 creature of toughness 5.
struct GallifreyBoard {
    runner: GameRunner,
    card: ObjectId,
    lethal_opposing: ObjectId,
    lethal_own: ObjectId,
    sturdy: ObjectId,
    targeted: ObjectId,
}

fn gallifrey_board(mana: &[ManaType]) -> GallifreyBoard {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let card = scenario.add_real_card(P0, "Gallifrey Falls", Zone::Hand, db);
    let lethal_opposing = scenario.add_creature(P1, "Opposing Two", 1, 2).id();
    let lethal_own = scenario.add_creature(P0, "Own Two", 1, 2).id();
    let targeted = scenario.add_creature(P0, "Phase Out Two", 1, 2).id();
    let sturdy = scenario.add_creature(P1, "Sturdy Five", 1, 5).id();
    scenario.with_mana_pool(P0, pool(mana));
    let mut runner = scenario.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    assert_eq!(runner.state().objects[&card].name, "Gallifrey Falls");
    assert_eq!(
        runner.state().objects[&card]
            .back_face
            .as_ref()
            .map(|face| face.name.as_str()),
        Some("No More"),
        "the real database fixture must retain No More as the split half"
    );
    GallifreyBoard {
        runner,
        card,
        lethal_opposing,
        lethal_own,
        sturdy,
        targeted,
    }
}

/// CR 709.3a + CR 709.3b + CR 614.1a: cast as its LEFT half only, Gallifrey Falls
/// deals 4 damage to each creature and exiles the ones that die. Only the left
/// half's {4}{R}{R} is paid and no creature phases out (ruling: on the stack an
/// unfused split spell has only that half's characteristics).
#[test]
fn gallifrey_falls_left_half_exiles_lethal_creatures() {
    let mut board = gallifrey_board(&[
        ManaType::Red,
        ManaType::Red,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);

    let commit = board
        .runner
        .cast(board.card)
        .casting_variant_face(CastingVariant::Normal, CastingVariantFace::Left)
        .commit();
    let StackEntryKind::Spell {
        casting_variant,
        actual_mana_spent,
        ..
    } = &commit
        .state()
        .stack
        .last()
        .expect("the left half is on the stack")
        .kind
    else {
        panic!("expected the split card to be a spell stack entry");
    };
    assert_eq!(*casting_variant, CastingVariant::Normal);
    assert_eq!(
        *actual_mana_spent, 6,
        "only the left half's {{4}}{{R}}{{R}} is paid"
    );
    let outcome = commit.resolve();

    assert_eq!(
        outcome.state().objects[&board.sturdy].damage_marked(Reader::Outside),
        4,
        "reach-guard: the left half dealt 4 damage to the toughness-5 creature"
    );
    assert_eq!(
        outcome.state().objects[&board.sturdy].zone,
        Zone::Battlefield
    );
    outcome.assert_zone(
        &[board.lethal_opposing, board.lethal_own, board.targeted],
        Zone::Exile,
    );
    assert!(!outcome.state().objects[&board.sturdy].is_phased_out());
    assert_eq!(outcome.state().players[0].mana_pool.total(), 0);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

/// CR 702.102a + CR 702.102c + CR 702.102d + CR 709.4d + CR 702.26b + CR 704.3 + CR 608.2c: cast FUSED, the left half
/// resolves first: every creature is dealt 4 damage and the rider installs; then
/// No More phases out the targeted creature, which is neither destroyed nor
/// exiled ("the targeted creatures will be dealt 4 damage first and then be
/// phased out, even if they had less than 4 toughness"). Untargeted lethal
/// creatures are exiled.
#[test]
fn fused_gallifrey_falls_deals_damage_then_phases_out_targeted_creature() {
    let mut board = gallifrey_board(&[
        ManaType::Red,
        ManaType::Red,
        ManaType::White,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
        ManaType::Colorless,
    ]);

    let commit = board
        .runner
        .cast(board.card)
        .casting_variant(CastingVariant::Fuse)
        .target_object(board.targeted)
        .commit();
    let selected = commit
        .selected_casting_variant()
        .expect("fuse is selected through CastingVariantChoice");
    assert_eq!(selected.variant, CastingVariant::Fuse);
    assert_eq!(
        selected.mana_cost.mana_value(),
        9,
        "CR 702.102c: {{4}}{{R}}{{R}} + {{2}}{{W}}"
    );
    let outcome = commit.resolve();

    let targeted = &outcome.state().objects[&board.targeted];
    assert_eq!(targeted.zone, Zone::Battlefield);
    assert!(targeted.is_phased_out(), "No More phased it out");
    assert_eq!(
        targeted.damage_marked(Reader::Outside),
        4,
        "dealt 4 damage first, even with toughness 2"
    );
    // The untargeted creatures of toughness 2 are exiled by the rider that the
    // left half's chain installed, although No More's targets sit in the same
    // merged chain.
    outcome.assert_zone(&[board.lethal_opposing, board.lethal_own], Zone::Exile);
    assert_eq!(
        outcome.state().objects[&board.sturdy].damage_marked(Reader::Outside),
        4
    );
    assert_eq!(outcome.state().players[0].mana_pool.total(), 0);
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
    assert!(outcome.state().stack.is_empty());
}

/// P1's half of the redirected-damage rows: real Gideon's Sacrifice in hand with
/// its {W}, and the permanents it shields.
struct RedirectBoard {
    runner: GameRunner,
    anger: ObjectId,
    sacrifice: ObjectId,
}

/// Cast Anger of the Gods as P0 and answer it as P1 with the real Gideon's
/// Sacrifice choosing `chosen`, through the production cast pipeline, then let the
/// whole stack resolve (the review's sequence for phase-rs/phase#11021).
fn anger_answered_by_gideons_sacrifice(board: &mut RedirectBoard, chosen: ObjectId) -> CastOutcome {
    let mut commit = board.runner.cast(board.anger).commit();
    commit
        .act(GameAction::PassPriority)
        .expect("P0 passes priority with Anger on the stack so P1 may respond");
    assert!(
        matches!(commit.state().waiting_for, WaitingFor::Priority { player } if player == P1),
        "P1 must hold priority to respond: {:?}",
        commit.state().waiting_for
    );
    let outcome = commit.cast(board.sacrifice).target_object(chosen).resolve();
    assert!(
        matches!(outcome.final_waiting_for(), WaitingFor::Priority { .. }),
        "the whole stack must finish resolving: {:?}",
        outcome.final_waiting_for()
    );
    assert!(outcome.state().stack.is_empty());
    outcome
}

/// F1 (phase-rs/phase#11021 review). CR 109.2 + CR 614.1 + CR 704.5i + CR 120.3c:
/// P0 casts Anger of the Gods and P1 responds with Gideon's Sacrifice choosing
/// Liliana of the Veil. The redirect makes Liliana a recipient of the damage, so
/// she is in the "dealt damage this way" set, but she was never a creature: at 0
/// loyalty she is put into the graveyard by the state-based action and the
/// "a creature ... would die" rider does not exile her. A creature of the same
/// cast that the shield does not cover is exiled (the rider is live).
#[test]
fn anger_of_the_gods_redirected_damage_does_not_exile_a_planeswalker() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // P1 controls the shielded permanents: Bears (covered by the redirect) and the
    // planeswalker the redirect lands on.
    let shielded_bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let liliana = scenario.add_real_card(P1, "Liliana of the Veil", Zone::Battlefield, db);
    let sacrifice = scenario.add_real_card(P1, "Gideon's Sacrifice", Zone::Hand, db);
    // P0 controls a creature the shield does not cover.
    let exposed_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.with_mana_pool(P0, pool(&anger().mana));
    scenario.with_mana_pool(P1, pool(&[ManaType::White]));
    let anger_card = scenario
        .add_spell_to_hand(P0, "Anger of the Gods", false)
        .with_mana_cost(anger().mana_cost)
        .from_oracle_text(ANGER)
        .id();
    let mut board = RedirectBoard {
        runner: scenario.build(),
        anger: anger_card,
        sacrifice,
    };
    // Reach-guard for the fixture: the real planeswalker starts at 3 loyalty (counters
    // and field), so Anger's redirected 3 damage is exactly lethal to her (CR 120.3c).
    let starting = &board.runner.state().objects[&liliana];
    assert_eq!(starting.loyalty(Reader::Outside), Some(3));
    assert_eq!(
        starting
            .counters(Reader::Outside)
            .get(&CounterType::Loyalty),
        Some(&3)
    );

    let outcome = anger_answered_by_gideons_sacrifice(&mut board, liliana);
    let dealt_to = |target: ObjectId| -> Vec<u32> {
        outcome
            .events()
            .iter()
            .filter_map(|event| match event {
                GameEvent::DamageDealt {
                    source_id,
                    target: TargetRef::Object(object),
                    amount,
                    ..
                } if *source_id == anger_card && *object == target => Some(*amount),
                _ => None,
            })
            .collect()
    };

    // Reach-guards, asserted before the discriminating outcome:
    // (a) the redirect fired and Liliana was dealt Anger's damage;
    assert_eq!(
        dealt_to(liliana),
        vec![3],
        "the redirect must deal Anger's 3 damage to Liliana"
    );
    // (b) the shield covered the Bears it protects: nothing dealt, nothing marked;
    assert!(dealt_to(shielded_bears).is_empty());
    let shielded = &outcome.state().objects[&shielded_bears];
    assert_eq!(shielded.zone, Zone::Battlefield);
    assert_eq!(shielded.damage_marked(Reader::Outside), 0);
    // (c) the rider is live: the creature the shield does not cover was dealt 3 and
    // exiled, so Liliana's destination below is the creature gate, not a missing
    // rider;
    assert_eq!(dealt_to(exposed_bears), vec![3]);
    assert_eq!(outcome.state().objects[&exposed_bears].zone, Zone::Exile);

    // CR 704.5i + CR 109.2: a planeswalker with 0 loyalty goes to the graveyard; the
    // rider names creatures only.
    assert_eq!(
        outcome.state().objects[&liliana].zone,
        Zone::Graveyard,
        "Liliana was never a creature, so the creature-only rider must not exile her"
    );
}

/// F1 sibling, the creature half of the type gate. Rulings for Annihilating Fire
/// and Pillar of Flame: a creature dealt damage "even if it wasn't the target
/// (because the damage was redirected somehow)" is exiled. CR 700.4 + CR 614.1a:
/// P1 shields two Grizzly Bears with Gideon's Sacrifice choosing Bears B; B takes
/// both 3-damage events (its own and the redirected one) and dies, and is exiled;
/// Bears A, whose damage was redirected away, is untouched. The creature conjunct
/// must not be inverted or swapped for another card type.
#[test]
fn anger_of_the_gods_exiles_a_creature_that_received_redirected_damage() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let redirected_away = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let recipient = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let sacrifice = scenario.add_real_card(P1, "Gideon's Sacrifice", Zone::Hand, db);
    let exposed_bears = scenario.add_real_card(P0, "Grizzly Bears", Zone::Battlefield, db);
    scenario.with_mana_pool(P0, pool(&anger().mana));
    scenario.with_mana_pool(P1, pool(&[ManaType::White]));
    let anger_card = scenario
        .add_spell_to_hand(P0, "Anger of the Gods", false)
        .with_mana_cost(anger().mana_cost)
        .from_oracle_text(ANGER)
        .id();
    let mut board = RedirectBoard {
        runner: scenario.build(),
        anger: anger_card,
        sacrifice,
    };

    let outcome = anger_answered_by_gideons_sacrifice(&mut board, recipient);

    // Reach-guards: the redirect fired (the recipient was dealt both events, the
    // shielded Bears none) and the rider is live (the exposed Bears is exiled).
    let dealt_to = |target: ObjectId| -> Vec<u32> {
        outcome
            .events()
            .iter()
            .filter_map(|event| match event {
                GameEvent::DamageDealt {
                    source_id,
                    target: TargetRef::Object(object),
                    amount,
                    ..
                } if *source_id == anger_card && *object == target => Some(*amount),
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        dealt_to(recipient),
        vec![3, 3],
        "the chosen Bears is dealt its own damage and the redirected damage"
    );
    assert!(dealt_to(redirected_away).is_empty());
    let away = &outcome.state().objects[&redirected_away];
    assert_eq!(away.zone, Zone::Battlefield);
    assert_eq!(away.damage_marked(Reader::Outside), 0);
    assert_eq!(outcome.state().objects[&exposed_bears].zone, Zone::Exile);

    assert_eq!(
        outcome.state().objects[&recipient].zone,
        Zone::Exile,
        "a creature that took redirected damage is still 'dealt damage this way'"
    );
}

/// F1 sibling on the single-target route (the eight "any target" faces share the
/// detector). CR 109.2 + CR 704.5i + CR 120.3c: Touch of the Void dealing 3 damage
/// to Liliana of the Veil (loyalty 3) leaves her in the graveyard, since she is not
/// "a creature"; a second Touch of the Void on a Grizzly Bears exiles it, which is
/// the positive reach-guard that the rider is live on this route. Touch of the Void
/// is built from its verbatim Oracle text (as Anger is).
#[test]
fn touch_of_the_void_on_a_planeswalker_does_not_exile_it() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let liliana = scenario.add_real_card(P1, "Liliana of the Veil", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let touch_of_the_void = |scenario: &mut GameScenario| {
        scenario
            .add_spell_to_hand(P0, "Touch of the Void", false)
            .with_mana_cost(cost(2, &[ManaCostShard::Red]))
            .from_oracle_text_with_keywords(&["Devoid"], TOUCH_OF_THE_VOID)
            .id()
    };
    let at_planeswalker = touch_of_the_void(&mut scenario);
    let at_creature = touch_of_the_void(&mut scenario);
    let touch_mana = [ManaType::Red, ManaType::Colorless, ManaType::Colorless];
    scenario.with_mana_pool(P0, pool(&touch_mana));
    let mut runner = scenario.build();

    let outcome = runner
        .cast(at_planeswalker)
        .target_object(liliana)
        .resolve();
    // Reach-guard: Liliana was dealt exactly her loyalty.
    assert!(
        outcome.events().iter().any(|event| matches!(
            event,
            GameEvent::DamageDealt {
                source_id,
                target: TargetRef::Object(target),
                amount: 3,
                ..
            } if *source_id == at_planeswalker && *target == liliana
        )),
        "Touch of the Void must deal 3 damage to Liliana"
    );
    assert_eq!(
        runner.state().objects[&liliana].zone,
        Zone::Graveyard,
        "Liliana was never a creature, so the creature-only rider must not exile her"
    );

    add_mana(&mut runner, &touch_mana);
    runner.cast(at_creature).target_object(bears).resolve();
    assert_eq!(
        runner.state().objects[&bears].zone,
        Zone::Exile,
        "reach-guard: the same rider exiles a creature it dealt lethal damage to"
    );
}

/// F1 timing (derived, not ruled): CR 614.1 + CR 613.1d + CR 700.4 + CR 109.2. A
/// replacement effect reads its noun when the event would happen, so a damaged
/// creature that is no longer a creature when it would die is not "a creature
/// ... would die". Anger of the Gods damages two Pillarfield Oxen (toughness 4,
/// both survive); Song of the Dryads makes one a Forest land, Suffering destroys
/// it and it goes to the graveyard, while Murder on the other (still a creature)
/// exiles it.
#[test]
fn anger_of_the_gods_rider_does_not_exile_a_damaged_creature_that_is_no_longer_a_creature() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let forested = scenario.add_real_card(P1, "Pillarfield Ox", Zone::Battlefield, db);
    let control = scenario.add_real_card(P1, "Pillarfield Ox", Zone::Battlefield, db);
    let song = scenario.add_real_card(P0, "Song of the Dryads", Zone::Hand, db);
    let suffering = scenario.add_real_card(P0, "Suffering", Zone::Hand, db);
    let murder = scenario.add_real_card(P0, "Murder", Zone::Hand, db);
    scenario.with_mana_pool(P0, pool(&anger().mana));
    let anger_card = scenario
        .add_spell_to_hand(P0, "Anger of the Gods", false)
        .with_mana_cost(anger().mana_cost)
        .from_oracle_text(ANGER)
        .id();
    let mut runner = scenario.build();

    runner.cast(anger_card).resolve();
    for ox in [forested, control] {
        let object = &runner.state().objects[&ox];
        assert_eq!(object.zone, Zone::Battlefield);
        assert_eq!(
            object.damage_marked(Reader::Outside),
            3,
            "reach-guard: Anger damaged {ox:?} without killing it"
        );
    }

    add_mana(
        &mut runner,
        &[ManaType::Green, ManaType::Colorless, ManaType::Colorless],
    );
    runner.cast(song).target_object(forested).resolve();
    {
        // Reach-guards, before the discriminating destroy: the Aura made it a
        // noncreature (layer-evaluated types), it is still damaged, and the rider
        // is installed on it.
        let object = &runner.state().objects[&forested];
        assert_eq!(object.zone, Zone::Battlefield);
        assert!(
            !object.card_types.core_types.contains(&CoreType::Creature),
            "Song of the Dryads must make the Ox a noncreature: {:?}",
            object.card_types
        );
        assert_eq!(object.damage_marked(Reader::Outside), 3);
        assert!(object
            .replacement_definitions
            .iter_all()
            .any(|def| def.event == ReplacementEvent::Moved));
    }

    add_mana(
        &mut runner,
        &[
            ManaType::Red,
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Colorless,
        ],
    );
    runner
        .cast(suffering)
        .modal_back_face(false)
        .target_object(forested)
        .resolve();
    assert_eq!(
        runner.state().objects[&forested].zone,
        Zone::Graveyard,
        "an Ox that is no longer a creature is not 'a creature ... would die'"
    );

    add_mana(
        &mut runner,
        &[ManaType::Black, ManaType::Black, ManaType::Colorless],
    );
    runner.cast(murder).target_object(control).resolve();
    assert_eq!(
        runner.state().objects[&control].zone,
        Zone::Exile,
        "reach-guard: the rider is live and its creature conjunct passes for a creature"
    );
}

fn add_pillar_of_flame(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_spell_to_hand(P0, "Pillar of Flame", false)
        .with_mana_cost(cost(0, &[ManaCostShard::Red]))
        .from_oracle_text(PILLAR_OF_FLAME)
        .id()
}

fn assert_completed(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "expected priority, got {:?}",
        runner.state().waiting_for
    );
    assert!(runner.state().stack.is_empty());
}

fn assert_damage(events: &[GameEvent], source: ObjectId, recipient: ObjectId, expected: &[u32]) {
    let amounts = events.iter().filter_map(|event| match event {
        GameEvent::DamageDealt {
            source_id,
            target: TargetRef::Object(object),
            amount,
            ..
        } if *source_id == source && *object == recipient => Some(*amount),
        _ => None,
    });
    assert!(
        amounts.eq(expected.iter().copied()),
        "expected damage {expected:?} from {source:?} to {recipient:?}; got events {events:?}"
    );
}

fn assert_prevented(events: &[GameEvent], source: ObjectId, target: ObjectId, expected: u32) {
    let prevented: u32 = events
        .iter()
        .filter_map(|event| match event {
            GameEvent::DamagePrevented {
                source_id,
                target: TargetRef::Object(object),
                amount,
            } if *source_id == source && *object == target => Some(*amount),
            _ => None,
        })
        .sum();
    assert_eq!(prevented, expected, "damage prevented for {target:?}");
}

fn doom_blade_destination(
    runner: &mut GameRunner,
    doom_blade: ObjectId,
    victim: ObjectId,
    expected: Zone,
) {
    assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);
    add_mana(runner, &[ManaType::Black, ManaType::Colorless]);
    let outcome = runner.cast(doom_blade).target_object(victim).resolve();
    assert_completed(runner);
    outcome.assert_zone(&[doom_blade], Zone::Graveyard);
    outcome.assert_zone(&[victim], expected);
}

/// The `exact_recipients` of the one parked exile rider from `source`. It can sit
/// below the top resolution frame, so the whole stack is searched; reading it as
/// JSON keeps this compiling against a build whose damage result lacks the field.
fn parked_recipients(state: &GameState, source: ObjectId) -> Option<Value> {
    fn collect<'a>(value: &'a Value, source: &Value, riders: &mut Vec<&'a Value>) {
        match value {
            Value::Object(fields) => {
                // Only a resolved ability has a source and a context; the printed
                // definitions the frames also carry have neither.
                if value["effect"]["type"] == "AddTargetReplacement"
                    && value["source_id"] == *source
                    && value["context"].is_object()
                {
                    riders.push(value);
                }
                fields
                    .values()
                    .for_each(|child| collect(child, source, riders));
            }
            Value::Array(items) => items
                .iter()
                .for_each(|child| collect(child, source, riders)),
            _ => {}
        }
    }

    let stack =
        serde_json::to_value(&state.resolution_stack).expect("serialize the resolution stack");
    let source = serde_json::to_value(source).expect("serialize the source id");
    let mut riders = Vec::new();
    collect(&stack, &source, &mut riders);
    assert_eq!(riders.len(), 1, "exactly one parked exile rider: {stack}");
    riders[0]["context"]["direct_damage_result"]
        .get("exact_recipients")
        .cloned()
}

/// Re-read P1's damage replacement order from `state` and return Furnace of
/// Rath's index in it.
fn furnace_choice_index(state: &GameState, furnace: ObjectId) -> usize {
    let WaitingFor::ReplacementChoice {
        player,
        candidates,
        kind: ReplacementChoiceKind::Order,
        ..
    } = &state.waiting_for
    else {
        panic!(
            "expected a damage replacement order, got {:?}",
            state.waiting_for
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(candidates.len(), 2);
    candidates
        .iter()
        .position(|candidate| candidate.source_id == furnace)
        .expect("Furnace of Rath must be one of the two choices")
}

/// CR 615.6 + CR 614.1a: a fully prevented hit cannot make a later death
/// exile the target. A nonlethal hit from the same spell still does.
#[test]
fn pillar_of_flame_exiles_only_the_survivor_it_actually_damaged() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let [exposed, shielded] =
        [(); 2].map(|()| scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db));
    let [kill_exposed, kill_shielded] =
        [(); 2].map(|()| scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db));
    let hands = scenario.add_real_card(P0, "Mending Hands", Zone::Hand, db);
    let [hit_exposed, hit_shielded] = [(); 2].map(|()| add_pillar_of_flame(&mut scenario));
    scenario.with_mana_pool(P0, pool(&[ManaType::White, ManaType::Red, ManaType::Red]));
    let mut runner = scenario.build();

    runner
        .cast(hands)
        .target_object(shielded)
        .resolve()
        .assert_zone(&[hands], Zone::Graveyard);
    assert_completed(&runner);

    let hit = runner.cast(hit_exposed).target_object(exposed).resolve();
    assert_completed(&runner);
    assert_damage(hit.events(), hit_exposed, exposed, &[2]);
    let stopped = runner.cast(hit_shielded).target_object(shielded).resolve();
    assert_completed(&runner);
    assert_prevented(stopped.events(), hit_shielded, shielded, 2);
    assert_damage(stopped.events(), hit_shielded, shielded, &[]);

    doom_blade_destination(&mut runner, kill_exposed, exposed, Zone::Exile);
    doom_blade_destination(&mut runner, kill_shielded, shielded, Zone::Graveyard);
}

/// CR 609.7a: respond to the damage spell so the original spell is a real
/// stack object available in Harm's Way's source-choice prompt.
fn answer_with_harms_way(
    runner: &mut GameRunner,
    spell: ObjectId,
    original: ObjectId,
    harms_way: ObjectId,
    recipient: ObjectId,
) -> CastOutcome {
    let mut committed = runner.cast(spell).target_object(original).commit();
    committed.act(GameAction::PassPriority).unwrap();
    let response = committed.cast(harms_way).target_object(recipient).resolve();
    assert!(matches!(
        response.final_waiting_for(),
        WaitingFor::DamageSourceChoice { player, options, .. }
            if *player == P1 && options.contains(&spell)
    ));
    committed
        .act(GameAction::ChooseDamageSource { source: spell })
        .unwrap();
    assert_eq!(committed.state().stack.len(), 1);
    let outcome = committed.resolve();
    outcome.assert_zone(&[harms_way], Zone::Graveyard);
    outcome
}

/// CR 614.9 + CR 608.2c: Harm's Way sends all of Pillar's hit to a creature
/// that was never its target. Only that recipient is exiled on a later death.
#[test]
fn pillar_of_flame_exiles_only_the_full_redirect_recipient() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let original = scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db);
    let recipient = scenario.add_real_card(P0, "Colossal Dreadmaw", Zone::Battlefield, db);
    let [kill_original, kill_recipient] =
        [(); 2].map(|()| scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db));
    let harms_way = scenario.add_real_card(P1, "Harm's Way", Zone::Hand, db);
    let pillar = add_pillar_of_flame(&mut scenario);
    scenario.with_mana_pool(P0, pool(&[ManaType::Red]));
    scenario.with_mana_pool(P1, pool(&[ManaType::White]));
    let mut runner = scenario.build();

    let hit = answer_with_harms_way(&mut runner, pillar, original, harms_way, recipient);
    assert_completed(&runner);
    assert_damage(hit.events(), pillar, original, &[]);
    assert_damage(hit.events(), pillar, recipient, &[2]);

    doom_blade_destination(&mut runner, kill_recipient, recipient, Zone::Exile);
    doom_blade_destination(&mut runner, kill_original, original, Zone::Graveyard);
}

/// CR 614.9 + CR 608.2c: Harm's Way diverts only two of Yamabushi's Flame's
/// three damage. The original target and the new recipient both qualify.
#[test]
fn yamabushis_flame_exiles_both_recipients_of_a_partial_redirect() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let original = scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db);
    let recipient = scenario.add_real_card(P0, "Colossal Dreadmaw", Zone::Battlefield, db);
    let [kill_original, kill_recipient] =
        [(); 2].map(|()| scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db));
    let harms_way = scenario.add_real_card(P1, "Harm's Way", Zone::Hand, db);
    let flame = scenario
        .add_spell_to_hand(P0, "Yamabushi's Flame", true)
        .with_mana_cost(cost(2, &[ManaCostShard::Red]))
        .from_oracle_text(YAMABUSHIS_FLAME)
        .id();
    scenario.with_mana_pool(
        P0,
        pool(&[ManaType::Red, ManaType::Colorless, ManaType::Colorless]),
    );
    scenario.with_mana_pool(P1, pool(&[ManaType::White]));
    let mut runner = scenario.build();

    let hit = answer_with_harms_way(&mut runner, flame, original, harms_way, recipient);
    assert_completed(&runner);
    assert_damage(hit.events(), flame, original, &[1]);
    assert_damage(hit.events(), flame, recipient, &[2]);

    doom_blade_destination(&mut runner, kill_original, original, Zone::Exile);
    doom_blade_destination(&mut runner, kill_recipient, recipient, Zone::Exile);
}

/// CR 616.1 + CR 614.9: the original hit must pause before either creature is
/// damaged. Applying Harm's Way first sends both damage away, then Furnace
/// doubles it; the resumed rider must still see the recipient of that hit.
#[test]
fn pillar_of_flame_exile_rider_resumes_after_original_hit_replacement_order() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let original = scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db);
    let recipient = scenario.add_real_card(P0, "Colossal Dreadmaw", Zone::Battlefield, db);
    let [kill_original, kill_recipient] =
        [(); 2].map(|()| scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db));
    let harms_way = scenario.add_real_card(P1, "Harm's Way", Zone::Hand, db);
    let furnace = scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
    let pillar = add_pillar_of_flame(&mut scenario);
    scenario.with_mana_pool(P0, pool(&[ManaType::Red]));
    scenario.with_mana_pool(P1, pool(&[ManaType::White]));
    let mut runner = scenario.build();

    let paused = answer_with_harms_way(&mut runner, pillar, original, harms_way, recipient);
    let WaitingFor::ReplacementChoice {
        player, candidates, ..
    } = paused.final_waiting_for()
    else {
        panic!(
            "the original hit must ask for replacement order, got {:?}",
            paused.final_waiting_for()
        );
    };
    assert_eq!(*player, P1, "the controller of the original target chooses");
    assert_eq!(candidates.len(), 2);
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate.source_id == furnace),
        "Furnace of Rath must be one of the two choices"
    );
    assert_damage(paused.events(), pillar, original, &[]);
    assert_damage(paused.events(), pillar, recipient, &[]);

    // Save and restore at the pause. No damage is recorded yet, so this covers the parked
    // rider and its empty receipt list; a recorded list is covered by the Anger test below
    // and in types/ability.rs.
    let empty_receipt = Some(serde_json::json!([]));
    assert_eq!(
        parked_recipients(runner.state(), pillar),
        empty_receipt,
        "reach-guard: the parked rider carries a measured-empty receipt list"
    );
    let saved = save(&runner);
    runner = GameRunner::from_state(restore(&saved).expect("restore at the replacement choice"));
    assert_eq!(parked_recipients(runner.state(), pillar), empty_receipt);
    let furnace_index = furnace_choice_index(runner.state(), furnace);

    let resumed = runner
        .act(GameAction::ChooseReplacement {
            index: 1 - furnace_index,
        })
        .expect("choose the Harm's Way shield before Furnace of Rath");
    assert_completed(&runner);
    assert_damage(&resumed.events, pillar, original, &[]);
    assert_damage(&resumed.events, pillar, recipient, &[4]);

    doom_blade_destination(&mut runner, kill_recipient, recipient, Zone::Exile);
    doom_blade_destination(&mut runner, kill_original, original, Zone::Graveyard);
}

/// CR 616.1: only the shielded creature needs a replacement order. Choosing
/// Furnace first leaves two damage after prevention. CR 614.1a + CR 704.5g:
/// all three lethally damaged creatures go to exile, including the creature
/// already marked with damage when the game was saved.
#[test]
fn anger_parked_recipient_prefix_round_trips_and_appends_answered_damage() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    // DamageAll visits creatures in battlefield order.
    let [first, shielded, last] =
        [(); 3].map(|()| scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db));
    let furnace = scenario.add_real_card(P0, "Furnace of Rath", Zone::Battlefield, db);
    let hands = scenario.add_real_card(P0, "Mending Hands", Zone::Hand, db);
    let anger = scenario
        .add_spell_to_hand(P0, "Anger of the Gods", false)
        .with_mana_cost(cost(1, &[ManaCostShard::Red, ManaCostShard::Red]))
        .from_oracle_text(ANGER)
        .id();
    scenario.with_mana_pool(
        P0,
        pool(&[
            ManaType::White,
            ManaType::Red,
            ManaType::Red,
            ManaType::Colorless,
        ]),
    );
    let mut runner = scenario.build();

    runner
        .cast(hands)
        .target_object(shielded)
        .resolve()
        .assert_zone(&[hands], Zone::Graveyard);
    assert_completed(&runner);

    let paused = runner.cast(anger).resolve();
    let WaitingFor::ReplacementChoice {
        player,
        candidates,
        kind: ReplacementChoiceKind::Order,
        ..
    } = paused.final_waiting_for()
    else {
        panic!(
            "expected a damage replacement order, got {:?}",
            paused.final_waiting_for()
        );
    };
    assert_eq!(*player, P1);
    assert_eq!(candidates.len(), 2);
    assert!(
        candidates
            .iter()
            .any(|candidate| candidate.source_id == furnace),
        "Furnace of Rath must be offered alongside the prevention shield"
    );
    assert_damage(paused.events(), anger, first, &[6]);
    assert_damage(paused.events(), anger, shielded, &[]);
    assert_damage(paused.events(), anger, last, &[]);
    assert_eq!(
        runner.state().objects[&first].damage_marked(Reader::Outside),
        6
    );

    let first_pin = ObjectIncarnationRef::from_object(&runner.state().objects[&first]);
    let first_receipt = serde_json::to_value([first_pin]).expect("serialize the first recipient");
    assert_eq!(
        parked_recipients(runner.state(), anger),
        Some(first_receipt.clone())
    );

    let saved = save(&runner);
    let mut resumed =
        GameRunner::from_state(restore(&saved).expect("restore at the replacement choice"));
    assert_eq!(
        parked_recipients(resumed.state(), anger),
        Some(first_receipt)
    );
    let furnace_index = furnace_choice_index(resumed.state(), furnace);
    // The restore settles nothing: all three are still on the battlefield.
    for (victim, marked) in [(first, 6), (shielded, 0), (last, 0)] {
        let object = &resumed.state().objects[&victim];
        assert_eq!(object.zone, Zone::Battlefield);
        assert_eq!(object.damage_marked(Reader::Outside), marked);
    }
    let answer = resumed
        .act(GameAction::ChooseReplacement {
            index: furnace_index,
        })
        .expect("double the shielded hit before preventing four damage");
    assert_completed(&resumed);
    assert_damage(&answer.events, anger, first, &[]);
    assert_prevented(&answer.events, anger, shielded, 4);
    assert_damage(&answer.events, anger, shielded, &[2]);
    assert_damage(&answer.events, anger, last, &[6]);
    for victim in [first, shielded, last] {
        assert_eq!(resumed.state().objects[&victim].zone, Zone::Exile);
    }
}

/// CR 120.8 + CR 608.2c: X=0 deals no damage, but the legal spell still shuffles
/// itself into its owner's library. X=1 is the positive control for the rider.
#[test]
fn red_suns_zenith_still_shuffles_at_zero_but_does_not_exile_its_target() {
    let db = shared_card_db().expect("integration card fixture must load");
    for (x, expected_damage, destination) in
        [(1, &[1][..], Zone::Exile), (0, &[][..], Zone::Graveyard)]
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let victim = scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db);
        let doom_blade = scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db);
        let zenith = scenario
            .add_spell_to_hand(P0, "Red Sun's Zenith", false)
            .with_mana_cost(cost(0, &[ManaCostShard::X, ManaCostShard::Red]))
            .from_oracle_text(RED_SUNS_ZENITH)
            .id();
        scenario.with_mana_pool(P0, pool(&[ManaType::Red, ManaType::Colorless]));
        let mut runner = scenario.build();

        let outcome = runner.cast(zenith).x(x).target_object(victim).resolve();
        assert_completed(&runner);
        outcome.assert_zone(&[zenith], Zone::Library);
        assert_damage(outcome.events(), zenith, victim, expected_damage);
        doom_blade_destination(&mut runner, doom_blade, victim, destination);
    }
}

/// CR 615.6 + CR 608.2c + CR 614.1a: Chandra's [−X] rider names the permanent
/// her damage was actually dealt to, not the one she targeted, so a fully
/// prevented hit cannot make a later death exile it.
#[test]
fn chandra_awakened_inferno_exiles_only_the_permanent_it_damaged() {
    let db = shared_card_db().expect("integration card fixture must load");
    let oracle = db
        .get_face_by_name("Chandra, Awakened Inferno")
        .expect("the fixture has Chandra, Awakened Inferno")
        .oracle_text
        .as_deref()
        .expect("Chandra has Oracle text");
    for shielded in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let victim = scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db);
        // Parsed here rather than loaded from the fixture, so the rider under test
        // is the current parser's.
        let chandra = scenario
            .add_planeswalker_from_oracle(P0, "Chandra, Awakened Inferno", "Chandra", 6, oracle)
            .id();
        let doom_blade = scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db);
        let hands = scenario.add_real_card(P0, "Mending Hands", Zone::Hand, db);
        scenario.with_mana_pool(P0, pool(&[ManaType::White]));
        let mut runner = scenario.build();
        assert_eq!(
            runner.state().objects[&chandra].loyalty(Reader::Outside),
            Some(6)
        );

        if shielded {
            runner
                .cast(hands)
                .target_object(victim)
                .resolve()
                .assert_zone(&[hands], Zone::Graveyard);
            assert_completed(&runner);
        }
        let hit = runner
            .activate(chandra, 2)
            .x(1)
            .target_object(victim)
            .resolve();
        assert_completed(&runner);
        // Reach-guards: X = 1 was paid and the target survived the ability.
        assert_eq!(
            runner.state().objects[&chandra].loyalty(Reader::Outside),
            Some(5)
        );
        assert_eq!(runner.state().objects[&victim].zone, Zone::Battlefield);

        let (prevented, damage, marked, destination): (u32, &[u32], u32, Zone) = if shielded {
            (1, &[], 0, Zone::Graveyard)
        } else {
            (0, &[1], 1, Zone::Exile)
        };
        assert_prevented(hit.events(), chandra, victim, prevented);
        assert_damage(hit.events(), chandra, victim, damage);
        assert_eq!(
            runner.state().objects[&victim].damage_marked(Reader::Outside),
            marked
        );
        doom_blade_destination(&mut runner, doom_blade, victim, destination);
    }
}

fn add_lake_to_planar_deck(runner: &mut GameRunner) -> ObjectId {
    let name = "Lake Silencio";
    let card_type = CardType {
        core_types: vec![CoreType::Plane],
        subtypes: vec!["Earth".into()],
        ..CardType::default()
    };
    let parsed = engine::parser::oracle::parse_oracle_text(
        LAKE_SILENCIO,
        name,
        &[],
        &["Plane".into()],
        &card_type.subtypes,
    );
    let mut face = CardFace {
        name: name.into(),
        mana_cost: ManaCost::NoCost,
        oracle_text: Some(LAKE_SILENCIO.into()),
        card_type,
        static_abilities: parsed.statics,
        triggers: parsed.triggers,
        ..CardFace::default()
    };
    synthesize_planechase(&mut face);

    let state = runner.state_mut();
    let card_id = CardId(state.next_object_id);
    let lake = create_object(state, card_id, P0, face.name.clone(), Zone::Command);
    let object = state.objects.get_mut(&lake).unwrap();
    apply_card_face_to_object(object, &face);
    object.face_down = true;
    // allow-raw-zone: initial face-down planar deck setup, still in Command (CR 901.4).
    state.command_zone.retain(|id| *id != lake);
    state.planar_deck.push_back(lake);
    lake
}

fn roll_planar_face(runner: &mut GameRunner, expected: PlanarDieFace) -> Vec<GameEvent> {
    // Probe reproducible seeds through the real action rather than relying on a
    // hard-coded RNG implementation or injecting the event/trigger.
    let rolled_expected = |events: &[GameEvent]| {
        events.iter().any(|event| {
            matches!(event, GameEvent::PlanarDieRolled { player_id, face }
                if *player_id == P0 && *face == expected)
        })
    };
    let seed = (0..512)
        .find(|seed| {
            let mut probe = GameRunner::from_state(runner.state().clone());
            probe.state_mut().rng = GameRng::seed_from_u64(*seed);
            probe
                .act(GameAction::RollPlanarDie)
                .is_ok_and(|result| rolled_expected(&result.events))
        })
        .expect("the legal planar die roll must have a seed for the requested face");
    runner.state_mut().rng = GameRng::seed_from_u64(seed);
    let rolled = runner.act(GameAction::RollPlanarDie).unwrap();
    assert!(rolled_expected(&rolled.events));
    rolled.events
}

fn pass_priority_for_one_trigger(runner: &mut GameRunner) -> Vec<GameEvent> {
    assert_eq!(runner.state().stack.len(), 1);
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P0
    ));
    let mut events = runner.act(GameAction::PassPriority).unwrap().events;
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player } if player == P1
    ));
    events.extend(runner.act(GameAction::PassPriority).unwrap().events);
    events
}

fn resolve_one_trigger(runner: &mut GameRunner) -> Vec<GameEvent> {
    let events = pass_priority_for_one_trigger(runner);
    assert_completed(runner);
    events
}

/// CR 701.31b + CR 901.9b + CR 603.3d: planeswalk to the printed plane, then
/// roll chaos and choose its target. CR 615.6 + CR 614.1a: its rider exiles a
/// lethally damaged creature, not one whose entire hit was prevented.
#[test]
fn lake_silencio_chaos_exiles_only_after_positive_damage() {
    let db = shared_card_db().expect("integration card fixture must load");
    for shielded in [false, true] {
        let mut scenario = GameScenario::new_with_format(FormatConfig::planechase(), 2, 0);
        scenario.at_phase(Phase::PreCombatMain);
        let naya = scenario.add_real_card(P0, "Naya", Zone::Command, db);
        let [victim, bystander] = [(); 2]
            .map(|()| scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, db));
        let shield = scenario.add_real_card(P0, "Shielded Passage", Zone::Hand, db);
        let doom_blade = scenario.add_real_card(P0, "Doom Blade", Zone::Hand, db);
        scenario.with_mana_pool(P0, pool(&[ManaType::White, ManaType::Colorless]));
        let mut runner = scenario.build();
        runner.state_mut().planar_controller = Some(P0);
        let lake = add_lake_to_planar_deck(&mut runner);
        assert_eq!(active_plane(runner.state()), Some(naya));
        assert!(runner.state().objects[&lake].face_down);

        roll_planar_face(&mut runner, PlanarDieFace::Planeswalk);
        let entered = resolve_one_trigger(&mut runner);
        assert!(entered.iter().any(|event| matches!(
            event, GameEvent::Planeswalked { player_id, from: Some(from), to: Some(to) }
                if *player_id == P0 && *from == naya && *to == lake
        )));
        assert_eq!(active_plane(runner.state()), Some(lake));
        assert!(!runner.state().objects[&lake].face_down);

        if shielded {
            runner
                .cast(shield)
                .target_object(victim)
                .resolve()
                .assert_zone(&[shield], Zone::Graveyard);
            assert_completed(&runner);
        }
        let rolled = roll_planar_face(&mut runner, PlanarDieFace::Chaos);
        assert!(rolled.iter().any(
            |event| matches!(event, GameEvent::ChaosEnsued { plane_id } if *plane_id == lake)
        ));
        assert!(matches!(
            &runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { player, source_id: Some(source), target_slots, .. }
                if *player == P0 && *source == lake && target_slots.len() == 1
                    && target_slots[0].legal_targets.contains(&TargetRef::Object(victim))
                    && target_slots[0].legal_targets.contains(&TargetRef::Object(bystander))
        ));
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(victim)),
            })
            .unwrap();
        let hit = resolve_one_trigger(&mut runner);
        assert_damage(&hit, lake, bystander, &[]);
        assert_eq!(runner.state().objects[&bystander].zone, Zone::Battlefield);
        if shielded {
            assert_prevented(&hit, lake, victim, 6);
            assert_damage(&hit, lake, victim, &[]);
            doom_blade_destination(&mut runner, doom_blade, victim, Zone::Graveyard);
        } else {
            assert_damage(&hit, lake, victim, &[6]);
            assert_eq!(runner.state().objects[&victim].zone, Zone::Exile);
        }
    }
}

fn attack_and_target_with_war_doctor(runner: &mut GameRunner, doctor: ObjectId, victim: ObjectId) {
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(doctor, AttackTarget::Player(P1))])
        .expect("The War Doctor attacks P1");

    // CR 508.1m + CR 603.3d: declaring the attacker triggers its ability;
    // its controller chooses the target as the trigger goes on the stack.
    assert!(matches!(
        &runner.state().waiting_for,
        WaitingFor::TriggerTargetSelection { player, source_id: Some(source), target_slots, .. }
            if *player == P0 && *source == doctor && target_slots.len() == 1
                && target_slots[0].legal_targets.contains(&TargetRef::Object(victim))
    ));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(victim)),
        })
        .expect("target Dreadmaw with The War Doctor's attack trigger");
}

/// CR 120.8 + CR 608.2c + CR 614.1a: exile only creatures dealt damage by
/// the attack trigger. Choosing a target at zero counters or dealing damage
/// with an independent Shock earlier that turn doesn't qualify.
#[test]
fn the_war_doctor_exiles_only_what_its_attack_trigger_damaged() {
    // Use the checked-in fixture even when FORGE_TEST_FULL_DB is set.
    let db = CardDatabase::from_integration_fixture_cached().expect("load the committed fixture");
    for (counters, expected_damage, destination) in
        [(1, &[1][..], Zone::Exile), (0, &[][..], Zone::Graveyard)]
    {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let doctor = scenario.add_real_card(P0, "The War Doctor", Zone::Battlefield, &db);
        let [victim, bystander] = [(); 2]
            .map(|()| scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, &db));
        let [doom_victim, doom_bystander] =
            [(); 2].map(|()| scenario.add_real_card(P0, "Doom Blade", Zone::Hand, &db));
        let shock = scenario.add_real_card(P0, "Shock", Zone::Hand, &db);
        scenario.with_counter(doctor, CounterType::Time, counters);
        scenario.with_mana_pool(P0, pool(&[ManaType::Red]));
        let mut runner = scenario.build();

        let hit = runner.cast(shock).target_object(bystander).resolve();
        assert_completed(&runner);
        assert_damage(hit.events(), shock, bystander, &[2]);

        attack_and_target_with_war_doctor(&mut runner, doctor, victim);
        let events = resolve_one_trigger(&mut runner);
        assert_damage(&events, doctor, victim, expected_damage);
        assert_damage(&events, doctor, bystander, &[]);

        doom_blade_destination(&mut runner, doom_bystander, bystander, Zone::Graveyard);
        doom_blade_destination(&mut runner, doom_victim, victim, destination);
    }
}

/// CR 702.15b + CR 616.1: the hit is already dealt when its lifelink gain
/// pauses to order replacements. CR 704.3 + CR 704.5h + CR 614.1a: the
/// resumed rider must be in place before deathtouch would destroy the creature.
#[test]
fn the_war_doctor_rider_survives_restore_at_a_lifelink_gain_choice() {
    let db = CardDatabase::from_integration_fixture_cached().expect("load the committed fixture");
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let doctor = scenario.add_real_card(P0, "The War Doctor", Zone::Battlefield, &db);
    let victim = scenario.add_real_card(P1, "Colossal Dreadmaw", Zone::Battlefield, &db);
    let collar = scenario.add_real_card(P0, "Basilisk Collar", Zone::Battlefield, &db);
    let rhox = scenario.add_real_card(P0, "Rhox Faithmender", Zone::Battlefield, &db);
    let leyline = scenario.add_real_card(P0, "Leyline of Hope", Zone::Battlefield, &db);
    scenario.with_counter(doctor, CounterType::Time, 1);
    scenario.with_mana_pool(P0, pool(&[ManaType::Colorless, ManaType::Colorless]));
    let mut runner = scenario.build();

    // CR 702.6a: pay for and resolve the printed Equip ability before combat.
    runner.activate(collar, 0).target_object(doctor).resolve();
    assert_completed(&runner);
    assert_eq!(
        runner.state().objects[&collar].attached_to,
        Some(AttachTarget::Object(doctor))
    );

    let pin = ObjectIncarnationRef::from_object(&runner.state().objects[&victim]);
    attack_and_target_with_war_doctor(&mut runner, doctor, victim);
    let events = pass_priority_for_one_trigger(&mut runner);
    assert_damage(&events, doctor, victim, &[1]);

    let expected_recipients = serde_json::to_value([pin]).expect("serialize the recipient pin");
    let saved = save(&runner);
    for branch in ["live", "restored"] {
        if branch == "restored" {
            runner =
                GameRunner::from_state(restore(&saved).expect("restore at the lifelink choice"));
        }
        let state = runner.state();
        let WaitingFor::ReplacementChoice {
            player,
            candidates,
            kind: ReplacementChoiceKind::Order,
            ..
        } = &state.waiting_for
        else {
            panic!(
                "{branch}: expected lifelink replacement order, got {:?}",
                state.waiting_for
            );
        };
        assert_eq!(*player, P0, "{branch}: the gaining player chooses");
        assert_eq!(candidates.len(), 2, "{branch}: two choices");
        assert!(candidates
            .iter()
            .any(|candidate| candidate.source_id == leyline));
        let rhox_index = candidates
            .iter()
            .position(|candidate| candidate.source_id == rhox)
            .expect("Rhox Faithmender must be offered alongside Leyline of Hope");
        assert_eq!(state.objects[&victim].zone, Zone::Battlefield, "{branch}");
        assert_eq!(
            state.objects[&victim].damage_marked(Reader::Outside),
            1,
            "{branch}"
        );

        // CR 400.7: the parked rider must name this exact battlefield
        // incarnation.
        let rider = &state
            .active_ability_continuation()
            .expect("the attack trigger's exile rider waits behind the lifelink choice")
            .chain;
        assert_eq!(rider.source_id, doctor, "{branch}");
        assert!(
            matches!(rider.effect, Effect::AddTargetReplacement { .. }),
            "{branch}"
        );
        assert_eq!(
            parked_recipients(state, doctor),
            Some(expected_recipients.clone()),
            "{branch}"
        );

        // CR 616.1f: double the gain first (1 × 2), then add 1.
        let answer = runner
            .act(GameAction::ChooseReplacement { index: rhox_index })
            .expect("apply Rhox Faithmender first");
        assert_damage(&answer.events, doctor, victim, &[]);
        runner.advance_until_stack_empty();
        assert_completed(&runner);
        assert_eq!(
            runner.state().objects[&victim].zone,
            Zone::Exile,
            "{branch}"
        );
        assert_eq!(runner.life(P0), 23, "{branch}");
        // CR 603.2: the Dreadmaw's exile triggers the Doctor's second ability.
        assert_eq!(
            runner.state().objects[&doctor]
                .counters(Reader::Outside)
                .get(&CounterType::Time),
            Some(&2),
            "{branch}: The War Doctor's exile trigger resolved"
        );
    }
}
