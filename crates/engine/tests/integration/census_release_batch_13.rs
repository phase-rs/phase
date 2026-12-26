//! Runtime witnesses for the nine rows released in batch 13. Each card lets a
//! player cast a card from a graveyard (Storm of Memories exiles it first and casts
//! it from exile) and adds "If that spell would be put into [a / your / their]
//! graveyard, exile it instead."
//!
//! Released: Arcane Heist; Efreet Flamepainter; Jace, Telepath Unbound; Sins of
//! the Past; The Dawning Archaic; Victor Timely, Wily Tycoon; Vohar, Vodalian
//! Desecrator; Wrexial, the Risen Deep; and Storm of Memories, whose tests are in
//! `storm_of_memories.rs`.
//!
//! Not released: Emet-Selch of the Third Seat. His exile clause works and is
//! tested here, but his cost reduction parses without "your" in "from your
//! graveyard", so his row stays.
//!
//! CR 614.1a: an effect that uses "instead" is a replacement effect. This one
//! follows the spell, so a permanent spell that resolved is not covered later
//! (Victor Timely's Mind Stone).
//!
//! Every card is the printed one: loaded from the card fixture where it holds the
//! card, otherwise built from the verbatim Oracle text. The one exception is Jace's
//! [-9] test, which builds him from that text at loyalty 9 (he enters with 5), as if
//! he had already gained the loyalty.

use engine::game::casting::can_cast_object_now;
use engine::game::combat::AttackTarget;
use engine::game::engine::EngineError;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{SpellStackToGraveyardReplacement, TargetRef};
use engine::types::actions::{CastChoice, GameAction};
use engine::types::confirmed_misparse::{ConfirmedMisparses, MisparseClass};
use engine::types::game_state::{CastOfferKind, CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::{assert_complete, shared_card_db};

const VICTOR_TIMELY: &str = "When Victor Timely enters, you may cast target artifact, instant, or sorcery card with mana value 4 or less from your graveyard without paying its mana cost. If that spell would be put into your graveyard, exile it instead.";

const THE_DAWNING_ARCHAIC: &str = "This spell costs {1} less to cast for each instant and sorcery card in your graveyard.\nReach\nWhenever The Dawning Archaic attacks, you may cast target instant or sorcery card from your graveyard without paying its mana cost. If that spell would be put into your graveyard, exile it instead.";

const EFREET_FLAMEPAINTER: &str = "Double strike\nWhenever this creature deals combat damage to a player, you may cast target instant or sorcery card from your graveyard without paying its mana cost. If that spell would be put into your graveyard, exile it instead.";

const ARCANE_HEIST: &str = "You may cast target instant or sorcery card from an opponent's graveyard without paying its mana cost. If that spell would be put into their graveyard, exile it instead.\nCipher (Then you may exile this spell card encoded on a creature you control. Whenever that creature deals combat damage to a player, its controller may cast a copy of the encoded card without paying its mana cost.)";

const JACE_TELEPATH_UNBOUND: &str = "[+1]: Up to one target creature gets -2/-0 until your next turn.\n[\u{2212}3]: You may cast target instant or sorcery card from your graveyard this turn. If that spell would be put into your graveyard, exile it instead.\n[\u{2212}9]: You get an emblem with \"Whenever you cast a spell, target opponent mills five cards.\"";

fn card(s: &mut GameScenario, player: PlayerId, name: &str, zone: Zone) -> ObjectId {
    s.add_real_card(
        player,
        name,
        zone,
        shared_card_db().expect("printed fixture"),
    )
}

fn mana(kind: ManaType, amount: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(kind, ObjectId(0), false, vec![]); amount]
}

/// P0's precombat main phase with six Forests in each library.
fn unfunded_table() -> GameScenario {
    unfunded_table_for(&[P0, P1])
}

/// [`unfunded_table`] for `players`.
fn unfunded_table_for(players: &[PlayerId]) -> GameScenario {
    let mut s = GameScenario::new_n_player(players.len() as u8, 42);
    s.at_phase(Phase::PreCombatMain);
    for &player in players {
        for _ in 0..6 {
            card(&mut s, player, "Forest", Zone::Library);
        }
    }
    s
}

/// [`unfunded_table`] with both mana pools funded.
fn table() -> GameScenario {
    let mut s = unfunded_table();
    for player in [P0, P1] {
        let pool = [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
        ]
        .into_iter()
        .flat_map(|kind| mana(kind, 6))
        .collect();
        s.with_mana_pool(player, pool);
    }
    s
}

fn zone(r: &GameRunner, id: ObjectId) -> Zone {
    r.state().objects[&id].zone
}

fn pool(r: &GameRunner, player: PlayerId) -> usize {
    r.state().players[player.0 as usize].mana_pool.total()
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

#[track_caller]
fn decide(r: &mut GameRunner, accept: bool) {
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "expected P0's \"you may cast\" prompt, got {:?}",
        r.state().waiting_for
    );
    r.act(GameAction::DecideOptionalEffect { accept })
        .expect("answer the \"you may cast\" prompt");
}

/// Accept the offered free cast of `card`, check that it cost no mana, and
/// resolve it.
#[track_caller]
fn cast_free_and_resolve(r: &mut GameRunner, card: ObjectId) {
    let before = pool(r, P0);
    decide(r, true);
    assert_eq!(zone(r, card), Zone::Stack);
    assert_eq!(pool(r, P0), before, "cast without paying its mana cost");
    r.advance_until_stack_empty();
}

/// Cards that "target instant or sorcery card from your graveyard" can't target: a
/// creature card in P0's graveyard and an instant in P1's.
fn illegal_graveyard_cards(s: &mut GameScenario) {
    card(s, P0, "Grizzly Bears", Zone::Graveyard);
    card(s, P1, "Revitalize", Zone::Graveyard);
}

/// Cast `spell` and stop at its target prompt.
#[track_caller]
fn announce_spell(r: &mut GameRunner, spell: ObjectId) {
    let card_id = r.state().objects[&spell].card_id;
    r.act(GameAction::CastSpell {
        object_id: spell,
        card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("cast the spell");
}

/// Activate ability `ability_index` of `source` and stop at its target prompt.
#[track_caller]
fn announce_ability(r: &mut GameRunner, source: ObjectId, ability_index: usize) {
    r.act(GameAction::ActivateAbility {
        source_id: source,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("activate the ability");
}

/// Attack P1 with `attacker` alone and stop when its attack is declared.
fn attack(r: &mut GameRunner, attacker: ObjectId) {
    r.advance_to_combat();
    r.declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("the attacker is legal");
}

/// The open target prompt of a spell or trigger offers exactly `legal`; choose
/// `target`.
#[track_caller]
fn choose_target(r: &mut GameRunner, legal: &[ObjectId], target: ObjectId) {
    let (target_slots, selection) = match &r.state().waiting_for {
        WaitingFor::TargetSelection {
            target_slots,
            selection,
            ..
        }
        | WaitingFor::TriggerTargetSelection {
            target_slots,
            selection,
            ..
        } => (target_slots, selection),
        other => panic!("expected a target prompt, got {other:?}"),
    };
    let offered = &target_slots[selection.current_slot].legal_targets;
    let expected: Vec<_> = legal.iter().copied().map(TargetRef::Object).collect();
    assert_eq!(offered.len(), expected.len(), "{offered:?}");
    assert!(
        expected.iter().all(|target| offered.contains(target)),
        "{offered:?}"
    );
    r.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Object(target)),
    })
    .expect("choose the target");
}

/// Enough for one Revitalize ({1}{W}).
fn fund_revitalize(r: &mut GameRunner) {
    for unit in mana(ManaType::White, 2) {
        let _ = r.state_mut().add_mana_to_pool(P0, unit);
    }
}

/// `permitted`, a Revitalize in P0's graveyard, stays castable through P0's end
/// step and not beyond the turn. `in_hand`, a second Revitalize, shows that P0 has
/// the timing and the mana to cast it in P1's upkeep.
///
/// CR 514.2: "until end of turn" and "this turn" effects end in the cleanup step.
#[track_caller]
fn assert_permission_ends_with_the_turn(
    r: &mut GameRunner,
    permitted: ObjectId,
    in_hand: ObjectId,
) {
    let turn = r.state().turn_number;
    r.advance_to_end_step();
    assert_eq!((r.state().turn_number, r.state().phase), (turn, Phase::End));
    assert_settled(r);
    fund_revitalize(r);
    assert!(can_cast_object_now(r.state(), P0, permitted));

    r.advance_to_upkeep();
    r.act(GameAction::PassPriority).expect("P1 passes to P0");
    assert_eq!(
        (r.state().turn_number, r.state().phase),
        (turn + 1, Phase::Upkeep)
    );
    assert_settled(r);
    // Mana pools empty between steps.
    fund_revitalize(r);
    assert!(can_cast_object_now(r.state(), P0, in_hand));
    assert!(!can_cast_object_now(r.state(), P0, permitted));

    let life = r.life(P0);
    let refusal = r.cast(permitted).try_resolve().err();
    assert!(
        matches!(
            &refusal,
            Some(EngineError::InvalidAction(why)) if why == "Card is not in a castable zone"
        ),
        "{refusal:?}"
    );
    assert_eq!(zone(r, permitted), Zone::Graveyard);
    assert_eq!((r.life(P0), pool(r, P0)), (life, 2));

    r.cast(in_hand).resolve();
    assert_eq!((r.life(P0), pool(r, P0)), (life + 3, 0));
    assert_eq!(zone(r, in_hand), Zone::Graveyard);
    assert_eq!(zone(r, permitted), Zone::Graveyard);
}

/// The nine released cards have no confirmed-misparse row; Emet-Selch keeps his.
#[test]
fn the_nine_rows_are_released_and_emet_selch_is_held() {
    let committed = ConfirmedMisparses::committed();
    for key in [
        "arcane heist",
        "efreet flamepainter",
        "jace, telepath unbound",
        "sins of the past",
        "storm of memories",
        "the dawning archaic",
        "victor timely, wily tycoon",
        "vohar, vodalian desecrator",
        "wrexial, the risen deep",
    ] {
        assert_eq!(committed.class_of(key), None, "{key}");
    }
    assert_eq!(
        committed.class_of("emet-selch of the third seat"),
        Some(MisparseClass::DroppedQualifier)
    );
}

// ---- Victor Timely, Wily Tycoon ----

/// Victor Timely in P0's hand and `name` in P0's graveyard. Returns Victor, that
/// card, and every legal target of his trigger. Also in the graveyards, and not
/// legal: an artifact with mana value 5, an instant with mana value 6, a creature
/// card, and an instant that is P1's.
fn victor_casts(s: &mut GameScenario, name: &str) -> (ObjectId, ObjectId, [ObjectId; 3]) {
    let victor = s
        .add_creature_to_hand(P0, "Victor Timely, Wily Tycoon", 3, 4)
        .from_oracle_text(VICTOR_TIMELY)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 4,
        })
        .as_legendary()
        .id();
    let sorcery = card(s, P0, "Chaplain's Blessing", Zone::Graveyard);
    let mana_value_four = card(s, P0, "Angel's Mercy", Zone::Graveyard);
    let target = card(s, P0, name, Zone::Graveyard);
    for decoy in ["Memory Jar", "Opportunity", "Grizzly Bears"] {
        card(s, P0, decoy, Zone::Graveyard);
    }
    card(s, P1, "Revitalize", Zone::Graveyard);
    (victor, target, [sorcery, mana_value_four, target])
}

/// Cast Victor Timely, choose `target` out of exactly `legal` with his trigger,
/// and accept. Stops with the free cast on the stack.
#[track_caller]
fn resolve_victor_to_the_free_cast(
    r: &mut GameRunner,
    victor: ObjectId,
    legal: &[ObjectId],
    target: ObjectId,
) {
    r.cast(victor).commit();
    r.advance_until_stack_empty();
    assert_eq!(zone(r, victor), Zone::Battlefield);
    choose_target(r, legal, target);
    r.advance_until_stack_empty();
    let before = pool(r, P0);
    decide(r, true);
    assert_eq!(zone(r, target), Zone::Stack);
    assert_eq!(pool(r, P0), before, "cast without paying its mana cost");
}

#[test]
fn victor_timely_exiles_the_instant_he_cast() {
    let mut s = table();
    let (victor, revitalize, legal) = victor_casts(&mut s, "Revitalize");
    let mut r = s.build();
    let life = r.life(P0);

    resolve_victor_to_the_free_cast(&mut r, victor, &legal, revitalize);
    r.advance_until_stack_empty();

    assert_settled(&r);
    assert_eq!(r.life(P0), life + 3);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
}

/// "That spell" is the spell: once Mind Stone resolved it is a permanent, and
/// destroying it puts it into the graveyard.
#[test]
fn victor_timely_does_not_exile_the_artifact_that_resolved() {
    let mut s = table();
    let (victor, mind_stone, legal) = victor_casts(&mut s, "Mind Stone");
    let shatter = card(&mut s, P1, "Shatter", Zone::Hand);
    let mut r = s.build();

    resolve_victor_to_the_free_cast(&mut r, victor, &legal, mind_stone);
    r.advance_until_stack_empty();
    assert_settled(&r);
    assert_eq!(zone(&r, mind_stone), Zone::Battlefield);

    r.act(GameAction::PassPriority).expect("P0 passes to P1");
    r.cast(shatter).target_object(mind_stone).resolve();

    assert_settled(&r);
    assert_eq!(zone(&r, shatter), Zone::Graveyard);
    assert_eq!(zone(&r, mind_stone), Zone::Graveyard);
}

#[test]
fn victor_timely_exiles_the_artifact_spell_that_was_countered() {
    let mut s = table();
    let (victor, mind_stone, legal) = victor_casts(&mut s, "Mind Stone");
    let counterspell = card(&mut s, P1, "Counterspell", Zone::Hand);
    let mut r = s.build();

    resolve_victor_to_the_free_cast(&mut r, victor, &legal, mind_stone);
    r.act(GameAction::PassPriority).expect("P0 passes to P1");
    r.cast(counterspell).target_object(mind_stone).resolve();

    assert_settled(&r);
    assert_eq!(zone(&r, counterspell), Zone::Graveyard);
    assert_eq!(zone(&r, mind_stone), Zone::Exile);
}

// ---- The Dawning Archaic ----

#[test]
fn the_dawning_archaic_exiles_the_card_it_cast_when_attacking() {
    let mut s = unfunded_table();
    let archaic = s
        .add_creature(P0, "The Dawning Archaic", 7, 7)
        .from_oracle_text_with_keywords(&["Reach"], THE_DAWNING_ARCHAIC)
        .as_legendary()
        .id();
    let blessing = card(&mut s, P0, "Chaplain's Blessing", Zone::Graveyard);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    illegal_graveyard_cards(&mut s);
    let mut r = s.build();
    let life = r.life(P0);

    attack(&mut r, archaic);
    choose_target(&mut r, &[blessing, revitalize], revitalize);
    r.advance_until_stack_empty();
    cast_free_and_resolve(&mut r, revitalize);

    assert_settled(&r);
    assert_eq!(r.life(P0), life + 3);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert_eq!(zone(&r, blessing), Zone::Graveyard);
}

/// {10} less {1} for each of the three instant and sorcery cards: seven mana pays
/// for it and six does not. The creature card in the graveyard doesn't count.
#[test]
fn the_dawning_archaic_costs_one_less_for_each_instant_and_sorcery() {
    let cast_with = |available: usize| {
        let mut s = unfunded_table();
        for name in [
            "Revitalize",
            "Chaplain's Blessing",
            "Angel's Mercy",
            "Grizzly Bears",
        ] {
            card(&mut s, P0, name, Zone::Graveyard);
        }
        let archaic = s
            .add_creature_to_hand(P0, "The Dawning Archaic", 7, 7)
            .from_oracle_text_with_keywords(&["Reach"], THE_DAWNING_ARCHAIC)
            .with_mana_cost(ManaCost::generic(10))
            .as_legendary()
            .id();
        s.with_mana_pool(P0, mana(ManaType::Colorless, available));
        let mut r = s.build();
        let refusal = r.cast(archaic).try_resolve().err();
        (zone(&r, archaic), pool(&r, P0), refusal)
    };

    let (zone, left, refusal) = cast_with(7);
    assert!(refusal.is_none(), "{refusal:?}");
    assert_eq!((zone, left), (Zone::Battlefield, 0));

    let (zone, left, refusal) = cast_with(6);
    assert!(
        matches!(
            &refusal,
            Some(EngineError::ActionNotAllowed(why)) if why == "Cannot pay mana cost"
        ),
        "{refusal:?}"
    );
    assert_eq!((zone, left), (Zone::Hand, 6));
}

// ---- Efreet Flamepainter ----

/// Double strike: one trigger for each combat damage step. The first cast is
/// exiled; the second is declined, so its card stays in the graveyard.
#[test]
fn efreet_flamepainter_exiles_the_card_it_cast_and_leaves_the_declined_one() {
    let mut s = unfunded_table();
    let efreet = s
        .add_creature(P0, "Efreet Flamepainter", 1, 4)
        .from_oracle_text_with_keywords(&["Double strike"], EFREET_FLAMEPAINTER)
        .id();
    let blessing = card(&mut s, P0, "Chaplain's Blessing", Zone::Graveyard);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    illegal_graveyard_cards(&mut s);
    let mut r = s.build();
    let (life, opposing_life) = (r.life(P0), r.life(P1));

    attack(&mut r, efreet);
    r.combat_damage();
    assert_eq!(r.life(P1), opposing_life - 1);
    choose_target(&mut r, &[blessing, revitalize], revitalize);
    r.advance_until_stack_empty();
    cast_free_and_resolve(&mut r, revitalize);
    assert_eq!(r.life(P0), life + 3);
    assert_eq!(zone(&r, revitalize), Zone::Exile);

    r.combat_damage();
    assert_eq!(r.life(P1), opposing_life - 2);
    decide(&mut r, false);
    r.advance_until_stack_empty();

    assert_settled(&r);
    assert_eq!(r.life(P0), life + 3);
    assert_eq!(zone(&r, blessing), Zone::Graveyard);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
}

// ---- Wrexial, the Risen Deep ----

/// Only cards in the damaged player's graveyard are legal targets, and the card
/// cast from it is exiled.
#[test]
fn wrexial_casts_from_the_damaged_players_graveyard_and_exiles_the_card() {
    let mut s = unfunded_table();
    let wrexial = card(&mut s, P0, "Wrexial, the Risen Deep", Zone::Battlefield);
    let own = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let blessing = card(&mut s, P1, "Chaplain's Blessing", Zone::Graveyard);
    let revitalize = card(&mut s, P1, "Revitalize", Zone::Graveyard);
    let mut r = s.build();
    let (life, opposing_life) = (r.life(P0), r.life(P1));

    attack(&mut r, wrexial);
    r.combat_damage();
    assert_eq!(r.life(P1), opposing_life - 5);
    choose_target(&mut r, &[blessing, revitalize], revitalize);
    r.advance_until_stack_empty();
    cast_free_and_resolve(&mut r, revitalize);

    assert_settled(&r);
    assert_eq!(r.life(P0), life + 3, "P0 cast it, so P0 gains the life");
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert_eq!(zone(&r, blessing), Zone::Graveyard);
    assert_eq!(zone(&r, own), Zone::Graveyard);
}

/// "That player's graveyard" is the damaged player's, not any opponent's: P2, who
/// was dealt no damage, also has an instant and a sorcery card in their graveyard.
#[test]
fn wrexial_does_not_offer_the_undamaged_opponents_cards() {
    let p2 = PlayerId(2);
    let mut s = unfunded_table_for(&[P0, P1, p2]);
    let wrexial = card(&mut s, P0, "Wrexial, the Risen Deep", Zone::Battlefield);
    let blessing = card(&mut s, P1, "Chaplain's Blessing", Zone::Graveyard);
    let revitalize = card(&mut s, P1, "Revitalize", Zone::Graveyard);
    let undamaged =
        ["Chaplain's Blessing", "Revitalize"].map(|name| card(&mut s, p2, name, Zone::Graveyard));
    let mut r = s.build();
    let life = [P0, P1, p2].map(|player| r.life(player));

    attack(&mut r, wrexial);
    r.combat_damage();
    assert_eq!(
        [P0, P1, p2].map(|player| r.life(player)),
        [life[0], life[1] - 5, life[2]]
    );
    choose_target(&mut r, &[blessing, revitalize], revitalize);
    r.advance_until_stack_empty();
    cast_free_and_resolve(&mut r, revitalize);

    assert_settled(&r);
    assert_eq!(r.life(P0), life[0] + 3);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert_eq!(zone(&r, blessing), Zone::Graveyard);
    assert_eq!(
        undamaged.map(|id| zone(&r, id)),
        [Zone::Graveyard, Zone::Graveyard]
    );
}

// ---- Arcane Heist ----

fn arcane_heist(s: &mut GameScenario) -> ObjectId {
    s.add_spell_to_hand(P0, "Arcane Heist", false)
        .from_oracle_text_with_keywords(&["Cipher"], ARCANE_HEIST)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Blue; 2],
            generic: 2,
        })
        .id()
}

/// Only cards in an opponent's graveyard are legal targets. Without a creature to
/// encode it on, Arcane Heist goes to the graveyard; the card it cast is exiled.
#[test]
fn arcane_heist_exiles_the_opponents_card_it_cast() {
    let mut s = table();
    let heist = arcane_heist(&mut s);
    let own = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let blessing = card(&mut s, P1, "Chaplain's Blessing", Zone::Graveyard);
    let revitalize = card(&mut s, P1, "Revitalize", Zone::Graveyard);
    let mut r = s.build();
    let life = r.life(P0);

    announce_spell(&mut r, heist);
    choose_target(&mut r, &[blessing, revitalize], revitalize);
    r.advance_until_stack_empty();
    cast_free_and_resolve(&mut r, revitalize);

    assert_settled(&r);
    assert_eq!(r.life(P0), life + 3);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert_eq!(zone(&r, blessing), Zone::Graveyard);
    assert_eq!(zone(&r, own), Zone::Graveyard);
    assert_eq!(zone(&r, heist), Zone::Graveyard);
}

/// CR 702.99a: the encoded card stays in exile, and combat damage by the encoded
/// creature casts a copy of it. The copy's rider exiles the second card.
#[test]
fn arcane_heists_encoded_copy_exiles_the_card_it_cast() {
    let mut s = table();
    let heist = arcane_heist(&mut s);
    let other_bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let bears = card(&mut s, P0, "Grizzly Bears", Zone::Battlefield);
    let blessing = card(&mut s, P1, "Chaplain's Blessing", Zone::Graveyard);
    let revitalize = card(&mut s, P1, "Revitalize", Zone::Graveyard);
    let mut r = s.build();
    let (life, opposing_life) = (r.life(P0), r.life(P1));

    r.cast(heist)
        .target_object(revitalize)
        .commit()
        .stop_at_optional()
        .resolve();
    decide(&mut r, true);
    assert!(
        matches!(
            &r.state().waiting_for,
            WaitingFor::CipherEncodeChoice { player: P0, card_id, creatures }
                if *card_id == heist && creatures[..] == [other_bears, bears]
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::CipherEncode {
        creature: Some(bears),
    })
    .expect("encode Arcane Heist on the second Bears");
    r.advance_until_stack_empty();
    assert_settled(&r);
    assert_eq!(r.life(P0), life + 3);
    assert_eq!(zone(&r, heist), Zone::Exile);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert_eq!(zone(&r, blessing), Zone::Graveyard);

    attack(&mut r, bears);
    r.combat_damage();
    assert_eq!(r.life(P1), opposing_life - 2);
    decide(&mut r, true);
    r.advance_until_stack_empty();
    cast_free_and_resolve(&mut r, blessing);

    assert_settled(&r);
    assert_eq!(r.life(P0), life + 8);
    assert_eq!(zone(&r, blessing), Zone::Exile);
    assert_eq!(zone(&r, heist), Zone::Exile);
}

// ---- Sins of the Past ----

/// The permission lasts for the turn: the card waits in the graveyard, is cast
/// later without paying, and is then exiled. Only the targeted card is castable.
#[test]
fn sins_of_the_past_exiles_the_card_cast_later_in_the_turn() {
    let mut s = table();
    let sins = card(&mut s, P0, "Sins of the Past", Zone::Hand);
    let blessing = card(&mut s, P0, "Chaplain's Blessing", Zone::Graveyard);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    illegal_graveyard_cards(&mut s);
    let mut r = s.build();
    let life = r.life(P0);

    announce_spell(&mut r, sins);
    choose_target(&mut r, &[blessing, revitalize], revitalize);
    r.advance_until_stack_empty();
    assert_settled(&r);
    assert_eq!(zone(&r, sins), Zone::Exile);
    assert_eq!(zone(&r, revitalize), Zone::Graveyard);
    assert!(can_cast_object_now(r.state(), P0, revitalize));
    assert!(!can_cast_object_now(r.state(), P0, blessing));

    let before = pool(&r, P0);
    r.cast(revitalize).resolve();

    assert_settled(&r);
    assert_eq!(pool(&r, P0), before, "cast without paying its mana cost");
    assert_eq!(r.life(P0), life + 3);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert_eq!(zone(&r, blessing), Zone::Graveyard);
}

/// Ruling: the card never gets put back into the graveyard, even if it's
/// countered, and can't be cast more than once.
#[test]
fn sins_of_the_past_exiles_the_card_that_was_countered() {
    let mut s = table();
    let sins = card(&mut s, P0, "Sins of the Past", Zone::Hand);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let counterspell = card(&mut s, P1, "Counterspell", Zone::Hand);
    let mut r = s.build();
    let life = r.life(P0);

    r.cast(sins).target_object(revitalize).resolve();
    r.cast(revitalize).commit();
    assert_eq!(zone(&r, revitalize), Zone::Stack);
    r.act(GameAction::PassPriority).expect("P0 passes to P1");
    r.cast(counterspell).target_object(revitalize).resolve();

    assert_settled(&r);
    assert_eq!(r.life(P0), life, "Revitalize was countered");
    assert_eq!(zone(&r, counterspell), Zone::Graveyard);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert!(!can_cast_object_now(r.state(), P0, revitalize));
}

/// "Until end of turn".
#[test]
fn sins_of_the_past_permission_ends_with_the_turn() {
    let mut s = table();
    let source = card(&mut s, P0, "Sins of the Past", Zone::Hand);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let in_hand = card(&mut s, P0, "Revitalize", Zone::Hand);
    let mut r = s.build();

    r.cast(source).target_object(revitalize).resolve();
    assert_settled(&r);

    assert_permission_ends_with_the_turn(&mut r, revitalize, in_hand);
}

// ---- Vohar, Vodalian Desecrator ----

#[test]
fn vohar_exiles_the_card_cast_with_his_sacrifice_ability() {
    let mut s = table();
    let vohar = card(&mut s, P0, "Vohar, Vodalian Desecrator", Zone::Battlefield);
    let blessing = card(&mut s, P0, "Chaplain's Blessing", Zone::Graveyard);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    illegal_graveyard_cards(&mut s);
    let mut r = s.build();
    let life = r.life(P0);

    announce_ability(&mut r, vohar, 1);
    choose_target(&mut r, &[blessing, revitalize], revitalize);
    r.advance_until_stack_empty();
    assert_settled(&r);
    assert_eq!(zone(&r, vohar), Zone::Graveyard);
    assert_eq!(zone(&r, revitalize), Zone::Graveyard);
    assert!(can_cast_object_now(r.state(), P0, revitalize));
    assert!(!can_cast_object_now(r.state(), P0, blessing));

    let before = pool(&r, P0);
    r.cast(revitalize).resolve();

    assert_settled(&r);
    assert_eq!(pool(&r, P0), before - 2, "Vohar's cast pays {{1}}{{W}}");
    assert_eq!(r.life(P0), life + 3);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert_eq!(zone(&r, blessing), Zone::Graveyard);
}

/// "This turn".
#[test]
fn vohar_permission_ends_with_the_turn() {
    let mut s = table();
    let source = card(&mut s, P0, "Vohar, Vodalian Desecrator", Zone::Battlefield);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let in_hand = card(&mut s, P0, "Revitalize", Zone::Hand);
    let mut r = s.build();

    r.activate(source, 1).target_object(revitalize).resolve();
    assert_settled(&r);

    assert_permission_ends_with_the_turn(&mut r, revitalize, in_hand);
}

// ---- Jace, Telepath Unbound ----

#[test]
fn jace_minus_three_exiles_the_card_cast_from_the_graveyard() {
    let mut s = table();
    let jace = card(&mut s, P0, "Jace, Telepath Unbound", Zone::Battlefield);
    let blessing = card(&mut s, P0, "Chaplain's Blessing", Zone::Graveyard);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    illegal_graveyard_cards(&mut s);
    let mut r = s.build();
    let life = r.life(P0);

    announce_ability(&mut r, jace, 1);
    choose_target(&mut r, &[blessing, revitalize], revitalize);
    r.advance_until_stack_empty();
    assert_settled(&r);
    assert_eq!(r.state().objects[&jace].loyalty(Reader::Outside), Some(2));
    assert_eq!(zone(&r, revitalize), Zone::Graveyard);
    assert!(can_cast_object_now(r.state(), P0, revitalize));
    assert!(!can_cast_object_now(r.state(), P0, blessing));

    let before = pool(&r, P0);
    r.cast(revitalize).resolve();

    assert_settled(&r);
    assert_eq!(pool(&r, P0), before - 2, "Jace's cast pays {{1}}{{W}}");
    assert_eq!(r.life(P0), life + 3);
    assert_eq!(zone(&r, revitalize), Zone::Exile);
    assert_eq!(zone(&r, blessing), Zone::Graveyard);
}

/// "This turn". Ruling: a card that wasn't cast that turn remains in the graveyard.
#[test]
fn jace_minus_three_permission_ends_with_the_turn() {
    let mut s = table();
    let source = card(&mut s, P0, "Jace, Telepath Unbound", Zone::Battlefield);
    let revitalize = card(&mut s, P0, "Revitalize", Zone::Graveyard);
    let in_hand = card(&mut s, P0, "Revitalize", Zone::Hand);
    let mut r = s.build();

    r.activate(source, 1).target_object(revitalize).resolve();
    assert_settled(&r);

    assert_permission_ends_with_the_turn(&mut r, revitalize, in_hand);
}

#[test]
fn jace_plus_one_shrinks_the_targeted_creature() {
    let mut s = table();
    let jace = card(&mut s, P0, "Jace, Telepath Unbound", Zone::Battlefield);
    let bears = card(&mut s, P1, "Grizzly Bears", Zone::Battlefield);
    let angel = card(&mut s, P1, "Serra Angel", Zone::Battlefield);
    let mut r = s.build();

    let outcome = r.activate(jace, 0).target_object(angel).resolve();

    assert_settled(&r);
    outcome.assert_power_toughness(angel, 2, 4);
    outcome.assert_power_toughness(bears, 2, 2);
    assert_eq!(r.state().objects[&jace].loyalty(Reader::Outside), Some(6));
}

#[test]
fn jace_minus_nine_emblem_mills_five_when_a_spell_is_cast() {
    let mut s = table();
    let jace = s
        .add_planeswalker_from_oracle(
            P0,
            "Jace, Telepath Unbound",
            "Jace",
            9,
            JACE_TELEPATH_UNBOUND,
        )
        .id();
    let blessing = card(&mut s, P0, "Chaplain's Blessing", Zone::Hand);
    let mut r = s.build();
    let life = r.life(P0);

    r.activate(jace, 2).resolve();
    assert_settled(&r);
    assert_eq!(zone(&r, jace), Zone::Graveyard);
    assert_eq!(r.state().players[1].graveyard.len(), 0);

    r.cast(blessing).target_player(P1).resolve();

    assert_settled(&r);
    assert_eq!(r.life(P0), life + 5);
    assert_eq!(r.state().players[1].graveyard.len(), 5);
    assert_eq!(r.state().players[1].library.len(), 1);
    assert_eq!(r.state().players[0].library.len(), 6);
}

// ---- Emet-Selch of the Third Seat (not released) ----

/// Angel's Mercy ({2}{W}{W}) costs {W}{W} when cast from the graveyard, and is
/// exiled. "Do this only once each turn": the next life loss offers nothing.
#[test]
fn emet_selch_exiles_the_card_cast_for_two_less_and_only_once() {
    let mut s = unfunded_table();
    card(
        &mut s,
        P0,
        "Emet-Selch of the Third Seat",
        Zone::Battlefield,
    );
    let mercy = card(&mut s, P0, "Angel's Mercy", Zone::Graveyard);
    let first_shock = card(&mut s, P0, "Shock", Zone::Hand);
    let second_shock = card(&mut s, P0, "Shock", Zone::Hand);
    // {R} for each Shock and exactly {W}{W} for Angel's Mercy.
    let mut funds = mana(ManaType::Red, 2);
    funds.extend(mana(ManaType::White, 2));
    s.with_mana_pool(P0, funds);
    let mut r = s.build();
    let (life, opposing_life) = (r.life(P0), r.life(P1));

    // Shock is in the graveyard when the trigger is put on the stack, so
    // Angel's Mercy is a choice between two legal targets.
    r.cast(first_shock)
        .target_player(P1)
        .target_object(mercy)
        .commit()
        .stop_at_optional()
        .resolve();
    assert_eq!(r.life(P1), opposing_life - 2);
    decide(&mut r, true);
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::CastOffer {
                player: P0,
                kind: CastOfferKind::GraveyardPaidCast {
                    hit_card,
                    graveyard_replacement: Some(SpellStackToGraveyardReplacement::Exile),
                    ..
                },
            } if hit_card == mercy
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::GraveyardPaidCastChoice {
        choice: CastChoice::Cast,
    })
    .expect("cast Angel's Mercy");
    assert!(
        matches!(
            r.state().waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ),
        "{:?}",
        r.state().waiting_for
    );
    r.act(GameAction::PassPriority).expect("pay {W}{W}");
    assert_eq!(zone(&r, mercy), Zone::Stack);
    let mana_pool = &r.state().players[0].mana_pool;
    assert_eq!(mana_pool.count_color(ManaType::White), 0);
    assert_eq!(mana_pool.count_color(ManaType::Red), 1);
    r.advance_until_stack_empty();

    assert_settled(&r);
    assert_eq!(r.life(P0), life + 7);
    assert_eq!(zone(&r, mercy), Zone::Exile);
    assert_eq!(
        zone(&r, first_shock),
        Zone::Graveyard,
        "a legal target remains for a second trigger"
    );

    r.cast(second_shock)
        .target_player(P1)
        .commit()
        .stop_at_optional()
        .resolve();

    assert_settled(&r);
    assert_eq!(
        r.life(P1),
        opposing_life - 4,
        "the opponent lost life again"
    );
    assert_eq!(zone(&r, first_shock), Zone::Graveyard);
    assert_eq!(zone(&r, second_shock), Zone::Graveyard);
}
