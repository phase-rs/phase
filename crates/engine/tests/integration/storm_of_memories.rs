//! Storm of Memories: every printed clause, driven through real casts.
//!
//! "Storm (When you cast this spell, copy it for each spell cast before it this
//! turn.)" / "Exile an instant or sorcery card with mana value 3 or less from
//! your graveyard at random. You may cast it without paying its mana cost. If
//! that spell would be put into a graveyard, exile it instead."
//!
//! CR 608.2d: a player can't choose an option that's impossible. When the
//! at-random pick finds no card there is no "it", so "you may cast it" must not
//! be offered. A Storm copy that takes the only eligible card leaves the
//! original spell in exactly that position. Rona, Tolarian Obliterator reaches
//! the same pick from a hand instead of a graveyard; Sin, Spira's Punishment
//! copies "that card" instead of casting it.
//!
//! Every card is the printed one: Storm of Memories is built from its verbatim
//! Oracle text, the other cards come from the card fixture.

use engine::game::object_reads::Reader;
use engine::game::scenario::{CastOutcome, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{EffectKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{assert_complete, shared_card_db};

const STORM_OF_MEMORIES: &str = "Storm (When you cast this spell, copy it for each spell cast before it this turn.)\nExile an instant or sorcery card with mana value 3 or less from your graveyard at random. You may cast it without paying its mana cost. If that spell would be put into a graveyard, exile it instead.";

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

/// P0's precombat main phase, both pools funded, and cards for Revitalize to draw.
fn table() -> GameScenario {
    seeded_table(42)
}

/// [`table`] with the game's random number generator seeded with `seed`.
fn seeded_table(seed: u64) -> GameScenario {
    let mut s = GameScenario::new_n_player(2, seed);
    s.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        let mana = [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ]
        .into_iter()
        .flat_map(|kind| (0..12).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
        .collect();
        s.with_mana_pool(player, mana);
        for _ in 0..3 {
            card(&mut s, player, "Forest", Zone::Library);
        }
    }
    s
}

fn storm_in_hand(s: &mut GameScenario) -> ObjectId {
    s.add_spell_to_hand(P0, "Storm of Memories", false)
        .from_oracle_text_with_keywords(&["Storm"], STORM_OF_MEMORIES)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Red; 3],
            generic: 2,
        })
        .id()
}

/// Cast `spell` and resolve until the first "you may" prompt or a settled board.
fn cast_to_optional(r: &mut GameRunner, spell: ObjectId) -> CastOutcome {
    r.cast(spell).commit().stop_at_optional().resolve()
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

#[track_caller]
fn assert_settled(r: &GameRunner) {
    assert_complete(r.state());
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "expected P0's priority with nothing left to answer, got {:?}",
        r.state().waiting_for
    );
}

/// "You may cast it" is being offered to P0 for exactly `card`, which is in exile.
#[track_caller]
fn assert_offered(r: &GameRunner, card: ObjectId) {
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice {
                player: P0,
                decision_subject_id: Some(subject),
                ..
            } if subject == card
        ),
        "expected the free cast of {card:?} to be offered, got {:?}",
        r.state().waiting_for
    );
    assert_eq!(zone(r, card), Zone::Exile);
}

fn decide(r: &mut GameRunner, accept: bool) {
    r.act(GameAction::DecideOptionalEffect { accept })
        .expect("answer the offered free cast");
}

fn choose_target(r: &mut GameRunner, target: TargetRef) {
    assert!(
        matches!(r.state().waiting_for, WaitingFor::TargetSelection { .. }),
        "the free cast must ask for its target, got {:?}",
        r.state().waiting_for
    );
    r.act(GameAction::ChooseTarget {
        target: Some(target),
    })
    .expect("choose the free cast's target");
}

/// The number of `ChangeZone` instructions of `source` that finished resolving.
/// The reach guard for a pick that moves nothing and offers nothing.
fn picks_resolved(events: &[GameEvent], source: ObjectId) -> usize {
    events
        .iter()
        .filter(|event| {
            matches!(
                event,
                GameEvent::EffectResolved {
                    kind: EffectKind::ChangeZone,
                    source_id,
                    ..
                } if *source_id == source
            )
        })
        .count()
}

/// The pick takes only an instant or sorcery card with mana value 3 or less, the
/// cast is free, and the cast card is exiled instead of going to the graveyard.
/// Storm of Memories itself goes to the graveyard (CR 608.2n).
#[test]
fn exiles_an_eligible_card_casts_it_free_and_exiles_the_spell() {
    let mut s = table();
    let storm = storm_in_hand(&mut s);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Graveyard);
    let mercy = card(&mut s, P0, "Angel's Mercy", Zone::Graveyard);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let mut r = s.build();
    let life = r.life(P0);

    cast_to_optional(&mut r, storm);
    assert_offered(&r, revitalize);
    let pool = r.state().players[0].mana_pool.total();
    decide(&mut r, true);
    assert_eq!(zone(&r, revitalize), Zone::Stack);
    assert_eq!(
        r.state().players[0].mana_pool.total(),
        pool,
        "the cast is without paying its mana cost"
    );
    r.advance_until_stack_empty();

    assert_settled(&r);
    assert_eq!(r.life(P0), life + 3);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert_eq!(zone(&r, mercy), Zone::Graveyard);
    assert_eq!(zone(&r, bears), Zone::Graveyard);
    assert_eq!(zone(&r, storm), Zone::Graveyard);
}

/// "At random": the game's random number generator makes the pick, not the order of
/// the graveyard. The mana value 3 card is picked under one seed and the mana value
/// 2 card under the other, on the same board.
#[test]
fn the_pick_is_random_and_takes_a_mana_value_three_card() {
    let play = |seed: u64| {
        let mut s = seeded_table(seed);
        let storm = storm_in_hand(&mut s);
        let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
        let divination = card(&mut s, P0, "Divination", Zone::Graveyard);
        let mut r = s.build();
        cast_to_optional(&mut r, storm);
        (r, revitalize, divination)
    };

    let (r, revitalize, divination) = play(3);
    assert_offered(&r, revitalize);
    assert_eq!(zone(&r, divination), Zone::Graveyard);

    let (mut r, revitalize, divination) = play(2);
    assert_offered(&r, divination);
    assert_eq!(zone(&r, revitalize), Zone::Graveyard);
    let hand = r.state().players[0].hand.len();
    decide(&mut r, true);
    r.advance_until_stack_empty();

    assert_settled(&r);
    assert_eq!(r.state().players[0].hand.len(), hand + 2);
    assert_eq!(zone(&r, divination), Zone::Exile);
    assert_eq!(zone(&r, revitalize), Zone::Graveyard);
}

/// CR 702.40a: two spells cast before it make two copies. Each copy and the
/// original picks its own card, and the spell cast from one pick resolves before
/// the next pick ("those spells will each resolve before more copies of Storm of
/// Memories resolve"). The copies aren't cast (CR 707.10).
#[test]
fn each_storm_copy_picks_and_resolves_its_own_card() {
    let mut s = table();
    let first_bears = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
    let second_bears = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
    let storm = storm_in_hand(&mut s);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let blessing = card(&mut s, P0, "Chaplain's Blessing", Zone::Graveyard);
    let shock = card(&mut s, P0, "Shock", Zone::Graveyard);
    let mut r = s.build();
    let (mut life, mut opposing_life) = (r.life(P0), r.life(P1));

    r.cast(first_bears).resolve();
    r.cast(second_bears).resolve();
    cast_to_optional(&mut r, storm);

    let mut unpicked = vec![revitalize, blessing, shock];
    for prompt in 1..=3 {
        let picked: Vec<_> = unpicked
            .iter()
            .copied()
            .filter(|&id| zone(&r, id) == Zone::Exile)
            .collect();
        let [picked] = picked[..] else {
            panic!("prompt {prompt}: exactly one new card is exiled, got {picked:?}");
        };
        unpicked.retain(|&id| id != picked);
        assert_offered(&r, picked);
        // The spells cast from the earlier picks have already resolved.
        assert_eq!((r.life(P0), r.life(P1)), (life, opposing_life));
        for &id in &unpicked {
            assert_eq!(zone(&r, id), Zone::Graveyard);
        }

        decide(&mut r, true);
        if picked == shock {
            choose_target(&mut r, TargetRef::Player(P1));
            opposing_life -= 2;
        } else if picked == revitalize {
            life += 3;
        } else {
            life += 5;
        }
        assert_eq!(zone(&r, picked), Zone::Stack);
        r.advance_until_stack_empty();
    }

    assert_settled(&r);
    assert!(unpicked.is_empty());
    assert_eq!((r.life(P0), r.life(P1)), (life, opposing_life));
    for id in [revitalize, blessing, shock] {
        assert_eq!(zone(&r, id), Zone::Exile);
    }
    assert_eq!(zone(&r, storm), Zone::Graveyard);
    assert_eq!(
        r.state().spells_cast_this_turn_by_player[&P0].len(),
        6,
        "two Bears, Storm of Memories and the three cards were cast; the copies were not"
    );
}

/// A countered spell is put into its owner's graveyard (CR 701.6a), so "If that
/// spell would be put into a graveyard, exile it instead" replaces that move
/// (CR 614.1a).
#[test]
fn a_countered_free_cast_is_exiled() {
    let mut s = table();
    let storm = storm_in_hand(&mut s);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let counterspell = card(&mut s, P1, "Counterspell", Zone::Hand);
    let mut r = s.build();
    let life = r.life(P0);

    cast_to_optional(&mut r, storm);
    assert_offered(&r, revitalize);
    decide(&mut r, true);
    assert_eq!(zone(&r, revitalize), Zone::Stack);
    r.act(GameAction::PassPriority).expect("P0 passes to P1");
    r.cast(counterspell).target_object(revitalize).resolve();

    assert_settled(&r);
    assert_eq!(zone(&r, counterspell), Zone::Graveyard);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert_eq!(r.life(P0), life, "the countered spell gains no life");
}

/// The rider also covers a spell that doesn't resolve because its only target is
/// gone (CR 608.2b).
#[test]
fn a_free_cast_whose_target_left_is_exiled() {
    let mut s = table();
    let storm = storm_in_hand(&mut s);
    let shock = card(&mut s, P0, "Shock", Zone::Graveyard);
    let bystander = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let victim = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let murder = card(&mut s, P1, "Murder", Zone::Hand);
    let mut r = s.build();

    cast_to_optional(&mut r, storm);
    assert_offered(&r, shock);
    decide(&mut r, true);
    choose_target(&mut r, TargetRef::Object(victim));
    assert_eq!(zone(&r, shock), Zone::Stack);
    r.act(GameAction::PassPriority).expect("P0 passes to P1");
    r.cast(murder).target_object(victim).resolve();

    assert_settled(&r);
    assert_eq!(zone(&r, murder), Zone::Graveyard);
    assert_eq!(zone(&r, victim), Zone::Graveyard);
    assert_eq!(zone(&r, shock), Zone::Exile);
    assert_eq!(zone(&r, bystander), Zone::Battlefield);
    assert_eq!(
        r.state().objects[&bystander].damage_marked(Reader::Outside),
        0
    );
}

/// Declining leaves the card where the pick put it: in exile.
#[test]
fn a_declined_card_stays_in_exile() {
    let mut s = table();
    let storm = storm_in_hand(&mut s);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let mut r = s.build();
    let life = r.life(P0);

    cast_to_optional(&mut r, storm);
    assert_offered(&r, revitalize);
    decide(&mut r, false);
    r.advance_until_stack_empty();

    assert_settled(&r);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert_eq!(zone(&r, storm), Zone::Graveyard);
    assert_eq!(r.life(P0), life);
}

/// A card that can't be cast because it has no legal target isn't offered, and
/// stays in exile (CR 608.2d). An artifact on the battlefield is what makes the
/// same card castable.
#[test]
fn a_card_with_no_legal_target_is_exiled_but_not_offered() {
    let play = |with_artifact: bool| {
        let mut s = table();
        let storm = storm_in_hand(&mut s);
        let shatter = card(&mut s, P0, "Shatter", Zone::Graveyard);
        if with_artifact {
            card(&mut s, P1, "Mind Stone", Zone::Battlefield);
        }
        let mut r = s.build();
        cast_to_optional(&mut r, storm);
        (r, storm, shatter)
    };

    let (r, _, shatter) = play(true);
    assert_offered(&r, shatter);

    let (r, storm, shatter) = play(false);
    assert_settled(&r);
    assert_eq!(zone(&r, shatter), Zone::Exile);
    assert_eq!(zone(&r, storm), Zone::Graveyard);
}

/// CR 608.2d: with an empty graveyard nothing is exiled, so no cast is offered. The
/// eligible instant in P1's graveyard is not in "your graveyard".
#[test]
fn an_empty_graveyard_offers_no_cast() {
    let mut s = table();
    let storm = storm_in_hand(&mut s);
    let opposing = card(&mut s, P1, "Revitalize", Zone::Graveyard);
    let mut r = s.build();

    let outcome = cast_to_optional(&mut r, storm);
    assert_eq!(picks_resolved(outcome.events(), storm), 1);

    assert_settled(&r);
    assert_eq!(zone(&r, storm), Zone::Graveyard);
    assert_eq!(zone(&r, opposing), Zone::Graveyard);
    assert!(r.state().exile.is_empty());
}

/// The same when the graveyard holds only cards the pick can't take: an instant with
/// mana value 4 and a creature card.
#[test]
fn a_graveyard_with_no_eligible_card_offers_no_cast() {
    let mut s = table();
    let storm = storm_in_hand(&mut s);
    let mercy = card(&mut s, P0, "Angel's Mercy", Zone::Graveyard);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Graveyard);
    let mut r = s.build();

    let outcome = cast_to_optional(&mut r, storm);
    assert_eq!(picks_resolved(outcome.events(), storm), 1);

    assert_settled(&r);
    assert_eq!(zone(&r, storm), Zone::Graveyard);
    assert_eq!(zone(&r, mercy), Zone::Graveyard);
    assert_eq!(zone(&r, bears), Zone::Graveyard);
}

/// One spell cast first, one eligible card: the copy takes it, so the original
/// has nothing to exile and offers no cast.
#[test]
fn the_original_offers_no_cast_after_its_copy_took_the_only_card() {
    let mut s = table();
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Hand);
    let storm = storm_in_hand(&mut s);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let mut r = s.build();
    let life = r.life(P0);

    r.cast(bears).resolve();
    cast_to_optional(&mut r, storm);
    assert_offered(&r, revitalize);
    assert_eq!(
        zone(&r, storm),
        Zone::Stack,
        "the offer comes from the copy: the original has not resolved yet"
    );
    decide(&mut r, true);
    r.advance_until_stack_empty();

    assert_settled(&r);
    assert_eq!(zone(&r, storm), Zone::Graveyard);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert_eq!(r.life(P0), life + 3);
}

/// P1 casts Shock at P0's Rona during P0's main phase; resolves until a prompt
/// or a settled board.
fn shock_rona(s: GameScenario, shock: ObjectId, rona: ObjectId) -> (GameRunner, CastOutcome) {
    let mut r = s.build();
    r.act(GameAction::PassPriority).expect("P0 passes to P1");
    let outcome = r
        .cast(shock)
        .target_object(rona)
        .commit()
        .stop_at_optional()
        .resolve();
    assert_eq!(zone(&r, shock), Zone::Graveyard);
    assert_eq!(
        r.state().objects[&rona].damage_marked(Reader::Outside),
        2,
        "Shock dealt damage to Rona, so her ability triggered"
    );
    (r, outcome)
}

/// "That source's controller exiles a card from their hand at random. If it's a
/// land card, you may put it onto the battlefield under your control. Otherwise,
/// you may cast it": with an empty hand neither option is offered.
#[test]
fn rona_offers_nothing_when_the_damage_sources_controller_has_no_hand() {
    let mut s = table();
    let rona = card(&mut s, P0, "Rona, Tolarian Obliterator", Zone::Battlefield);
    let shock = card(&mut s, P1, "Shock", Zone::Hand);

    let (r, outcome) = shock_rona(s, shock, rona);
    assert_eq!(picks_resolved(outcome.events(), rona), 1);

    assert_settled(&r);
    assert_eq!(zone(&r, rona), Zone::Battlefield);
    assert!(r.state().exile.is_empty());
}

/// The control for the empty hand: a land in it is exiled, offered, and enters
/// under Rona's controller's control.
#[test]
fn rona_offers_the_land_exiled_from_the_damage_sources_controllers_hand() {
    let mut s = table();
    let rona = card(&mut s, P0, "Rona, Tolarian Obliterator", Zone::Battlefield);
    let shock = card(&mut s, P1, "Shock", Zone::Hand);
    let forest = card(&mut s, P1, "Forest", Zone::Hand);

    let (mut r, _) = shock_rona(s, shock, rona);
    assert_offered(&r, forest);
    decide(&mut r, true);
    r.advance_until_stack_empty();

    assert_settled(&r);
    assert_eq!(zone(&r, forest), Zone::Battlefield);
    assert_eq!(r.state().objects[&forest].controller, P0);
    assert_eq!(r.state().objects[&forest].owner, P1);
}

/// "Exile a permanent card from your graveyard at random, then create a tapped token
/// that's a copy of that card": with no permanent card in the graveyard there is no
/// "that card", so no token is made. A creature card there is what makes one.
#[test]
fn sin_makes_no_token_when_the_graveyard_has_no_permanent_card() {
    let play = |with_bears: bool| {
        let mut s = table();
        let sin = card(&mut s, P0, "Sin, Spira's Punishment", Zone::Hand);
        let instant = card(&mut s, P0, "Revitalize", Zone::Graveyard);
        let opposing = card(&mut s, P1, "Grizzly Bears", Zone::Graveyard);
        if with_bears {
            card(&mut s, P0, "Grizzly Bears", Zone::Graveyard);
        }
        let mut r = s.build();
        let outcome = r.cast(sin).resolve();
        assert_eq!(picks_resolved(outcome.events(), sin), 1);

        assert_settled(&r);
        assert_eq!(zone(&r, sin), Zone::Battlefield);
        assert_eq!(zone(&r, instant), Zone::Graveyard);
        assert_eq!(zone(&r, opposing), Zone::Graveyard);
        let tokens: Vec<_> = r
            .state()
            .objects
            .values()
            .filter(|object| object.is_token)
            .map(|token| (token.name.clone(), token.zone, token.tapped))
            .collect();
        (tokens, r.state().exile.len())
    };

    assert_eq!(
        play(true),
        (
            vec![("Grizzly Bears".to_string(), Zone::Battlefield, true)],
            1
        )
    );
    assert_eq!(play(false), (vec![], 0));
}
