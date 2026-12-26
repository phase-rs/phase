use std::collections::BTreeSet;

use crate::support::{restore, save, shared_card_db};
use engine::game::engine::apply;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::filter_state_for_viewer;
use engine::parser::oracle::parse_oracle_text;
use engine::types::ability::{
    CardPlayMode, CastFromZoneDriver, CastPermissionConstraint, Comparator, Effect,
    LibraryPosition, ObjectScope, OriginConstraint, QuantityExpr, QuantityRef, TargetFilter,
    ThisWayCause,
};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::WaitingFor;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::triggers::TriggerMode;
use engine::types::zones::Zone;
use engine::types::ObjectId;

const SUNBIRD: &str = "Sunbird's Invocation";
const FOUR: [&str; 4] = ["Hill Giant", "Serra Angel", "Forest", "Llanowar Elves"];

// SHAPE — CR 603.2 + CR 202.3 + CR 608.2g: both quantities read the same spell.
#[test]
fn printed_reveal_cast_and_cleanup() {
    let face = shared_card_db().unwrap().get_face_by_name(SUNBIRD).unwrap();
    let parsed = parse_oracle_text(
        face.oracle_text.as_deref().unwrap(),
        SUNBIRD,
        &[],
        &["Enchantment".into()],
        &[],
    );
    let [trigger] = parsed.triggers.as_slice() else {
        panic!("one cast trigger")
    };
    assert_eq!(trigger.mode, TriggerMode::SpellCast);
    assert_eq!(trigger.valid_target, Some(TargetFilter::Controller));
    assert!(trigger.valid_card.is_none());
    assert!(!trigger.optional);
    assert_eq!(
        trigger.spell_cast_origin,
        OriginConstraint::Equals(Zone::Hand)
    );
    let mv = QuantityExpr::Ref {
        qty: QuantityRef::ObjectManaValue {
            scope: ObjectScope::EventSource,
        },
    };
    let dig = trigger.execute.as_deref().unwrap();
    assert!(matches!(&*dig.effect, Effect::Dig {
        player: TargetFilter::Controller, source, count, keep_count: Some(0), reveal: true,
        destination: None, rest_destination: None, ..
    } if source.is_library() && count == &mv));
    let cast = dig.sub_ability.as_deref().unwrap();
    assert!(cast.optional);
    assert!(matches!(&*cast.effect, Effect::CastFromZone {
        target: TargetFilter::ExiledBySource, mode: CardPlayMode::Cast,
        driver: CastFromZoneDriver::DuringResolution, without_paying_mana_cost: true,
        constraint: Some(CastPermissionConstraint::ManaValue { comparator: Comparator::LE, value }), ..
    } if value == &mv));
    for branch in [&cast.sub_ability, &cast.else_ability] {
        assert!(matches!(
            *branch.as_ref().unwrap().effect,
            Effect::PutAtLibraryPosition {
                target: TargetFilter::ExiledBySource,
                count: QuantityExpr::Fixed { value: 0 },
                position: LibraryPosition::Bottom,
                ..
            }
        ));
    }
    assert_eq!(parsed.triggers, face.triggers);
}

// SHAPE — CR 608.2c: preserve the opponent-library and hand readings.
#[test]
fn other_batch_wordings_keep_their_printed_parses() {
    for (name, kind) in [
        ("Talent of the Telepath", "Sorcery"),
        ("Mindclaw Shaman", "Creature"),
    ] {
        let face = shared_card_db().unwrap().get_face_by_name(name).unwrap();
        let parsed = parse_oracle_text(
            face.oracle_text.as_deref().unwrap(),
            name,
            &[],
            &[kind.into()],
            &[],
        );
        assert_eq!(parsed.abilities, face.abilities, "{name}");
        assert_eq!(parsed.triggers, face.triggers, "{name}");
    }
}

// Synthetic: no printed card reveals and then mills before the cast. The nearest
// are Sunbird's Invocation and Summons of Saruman, which prints "from among them"
// after its mill. CR 608.2c + CR 701.17c: "them" is the milled cards.
#[test]
fn from_among_them_tracks_the_mill_after_a_reveal() {
    let face = shared_card_db().unwrap().get_face_by_name(SUNBIRD).unwrap();
    let text = face
        .oracle_text
        .as_ref()
        .unwrap()
        .replace("You may cast", "Mill two cards. You may cast")
        .replace("cards revealed this way", "them");
    let parsed = parse_oracle_text(&text, SUNBIRD, &[], &["Enchantment".into()], &[]);
    let reveal = parsed.triggers[0].execute.as_deref().unwrap();
    assert!(matches!(*reveal.effect, Effect::Dig { reveal: true, .. }));
    let mill = reveal.sub_ability.as_deref().unwrap();
    assert!(matches!(*mill.effect, Effect::Mill { .. }));
    assert!(matches!(
        *mill.sub_ability.as_ref().unwrap().effect,
        Effect::CastFromZone {
            target: TargetFilter::TrackedSetFiltered {
                caused_by: Some(ThisWayCause::Milled),
                ..
            },
            driver: CastFromZoneDriver::ResolutionWindow { .. },
            ..
        }
    ));
}

fn setup(seed: u64, players: u8, top: [&str; 4]) -> (GameScenario, [ObjectId; 4], ObjectId) {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new_n_player(players, seed);
    s.at_phase(Phase::PreCombatMain);
    s.add_real_card(P0, SUNBIRD, Zone::Battlefield, db);
    let cards = top.map(|name| s.add_real_card(P0, name, Zone::Library, db));
    let deeper = s.add_real_card(P0, "Llanowar Elves", Zone::Library, db);
    (s, cards, deeper)
}

fn fund(s: &mut GameScenario, player: PlayerId, mana: &[ManaType]) {
    s.with_mana_pool(
        player,
        mana.iter()
            .map(|&m| ManaUnit::new(m, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn trigger(mut s: GameScenario) -> (GameRunner, ObjectId) {
    let spell = s.add_real_card(P0, "Juggernaut", Zone::Hand, shared_card_db().unwrap());
    fund(&mut s, P0, &[ManaType::Colorless; 4]);
    let mut r = s.build();
    r.cast(spell).commit();
    assert_eq!(r.state().stack.len(), 2);
    r.resolve_top();
    (r, spell)
}

fn decide(r: &mut GameRunner, accept: bool) {
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::OptionalEffectChoice { player: P0, .. }
    ));
    r.act(GameAction::DecideOptionalEffect { accept }).unwrap();
}

fn sorted(mut ids: Vec<ObjectId>) -> Vec<ObjectId> {
    ids.sort_unstable();
    ids
}

fn offered(r: &GameRunner, expected: &[ObjectId]) {
    let WaitingFor::EffectZoneChoice {
        player: P0,
        zone: Zone::Library,
        min_count: 0,
        count: 1,
        cards,
        ..
    } = &r.state().waiting_for
    else {
        panic!(
            "expected library choice, got {}",
            r.state().waiting_for.variant_name()
        )
    };
    assert_eq!(sorted(cards.clone()), sorted(expected.to_vec()));
}

fn stack(r: &GameRunner, spells: &[ObjectId]) {
    assert!(matches!(r.state().waiting_for, WaitingFor::Priority { .. }));
    assert_eq!(
        r.state()
            .stack
            .iter()
            .map(|e| e.source_id)
            .collect::<Vec<_>>(),
        spells
    );
}

fn library(r: &GameRunner) -> Vec<ObjectId> {
    r.state().players[0].library.iter().copied().collect()
}

// CR 608.2c: only the uncast part of the reveal moves below the unseen card.
fn bottom(r: &GameRunner, deeper: ObjectId, rest: &[ObjectId]) -> Vec<ObjectId> {
    let ids = library(r);
    assert_eq!(ids[0], deeper);
    assert_eq!(sorted(ids[1..].to_vec()), sorted(rest.to_vec()));
    assert!(r.state().exile.is_empty());
    assert!(ids
        .iter()
        .all(|id| r.state().objects[id].casting_permissions.is_empty()));
    ids
}

// CR 701.20a + CR 608.2d + CR 608.2g: everyone sees the batch, only its controller chooses.
#[test]
fn public_choice_resumes_and_casts_for_free_above_the_original() {
    let (s, cards, deeper) = setup(42, 3, FOUR);
    let [four, five, land, one] = cards;
    let (mut r, original) = trigger(s);
    decide(&mut r, true);
    offered(&r, &[four, one]);
    let mut r = GameRunner::from_state(restore(&save(&r)).unwrap());
    offered(&r, &[four, one]);
    let pick = GameAction::SelectCards { cards: vec![four] };
    for viewer in [P1, PlayerId(2)] {
        let view = filter_state_for_viewer(r.state(), viewer);
        for id in cards {
            assert_eq!(view.objects[&id].name, r.state().objects[&id].name);
        }
        assert_eq!(view.objects[&deeper].name, "Hidden Card");
        assert!(apply(&mut r.state().clone(), viewer, pick.clone()).is_err());
    }
    assert_eq!(r.state().players[0].mana_pool.total(), 0);
    r.act(pick).unwrap();
    // CR 603.2: the free spell came from the library and did not retrigger.
    stack(&r, &[original, four]);
    let ids = bottom(&r, deeper, &[five, land, one]);
    // CR 701.20d + CR 401.2: hidden identities and no recoverable order.
    for viewer in [P1, PlayerId(2)] {
        let view = filter_state_for_viewer(r.state(), viewer);
        assert!(ids.iter().all(|id| view.objects[id].name == "Hidden Card"));
        assert_eq!(
            view.players[0].library.iter().copied().collect::<Vec<_>>(),
            sorted(ids.clone())
        );
    }
}

// CR 608.2c + CR 608.2d: either decline leaves the entire batch for random placement.
#[test]
fn both_declines_randomize_the_whole_batch() {
    for open in [false, true] {
        let mut orders = BTreeSet::new();
        for seed in [4, 19, 42, 93] {
            let (s, cards, deeper) = setup(seed, 2, FOUR);
            let (mut r, original) = trigger(s);
            decide(&mut r, open);
            if open {
                offered(&r, &[cards[0], cards[3]]);
                r.act(GameAction::SelectCards { cards: vec![] }).unwrap();
            }
            stack(&r, &[original]);
            orders.insert(bottom(&r, deeper, &cards));
        }
        assert!(orders.len() > 1);
    }
}

// CR 733.1 + CR 608.2c: the uncast Bolt is the entire rest of the reveal.
#[test]
fn cancelling_the_only_revealed_card_bottoms_it() {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    s.add_real_card(P0, SUNBIRD, Zone::Battlefield, db);
    let ring = s.add_real_card(P0, "Sol Ring", Zone::Hand, db);
    let bolt = s.add_real_card(P0, "Lightning Bolt", Zone::Library, db);
    let island = s.add_real_card(P0, "Island", Zone::Library, db);
    fund(&mut s, P0, &[ManaType::Colorless]);
    let mut r = s.build();
    r.cast(ring).commit();
    assert_eq!(r.state().stack.len(), 2);
    r.resolve_top();
    decide(&mut r, true);
    offered(&r, &[bolt]);
    r.act(GameAction::SelectCards { cards: vec![bolt] })
        .unwrap();
    assert!(matches!(&r.state().waiting_for,
        WaitingFor::TargetSelection { player: P0, pending_cast, .. }
            if pending_cast.object_id == bolt));
    r.act(GameAction::CancelCast).unwrap();
    stack(&r, &[ring]);
    assert!(matches!(
        r.state().waiting_for,
        WaitingFor::Priority { player: P0, .. }
    ));
    assert!(r.state().resolving_stack_entry.is_none());
    assert!(r.state().active_ability_continuation().is_none());
    bottom(&r, island, &[bolt]);
    assert_eq!(r.state().objects[&bolt].zone, Zone::Library);
}

// CR 701.20a + CR 608.2d: reveal all four even when none can be cast.
#[test]
fn no_eligible_spell_bottoms_the_reveal_without_a_card_choice() {
    let top = ["Island", "Serra Angel", "Forest", "Serra Angel"];
    let (mut s, cards, deeper) = setup(42, 2, top);
    let original = s.add_real_card(P0, "Juggernaut", Zone::Hand, shared_card_db().unwrap());
    fund(&mut s, P0, &[ManaType::Colorless; 4]);
    let mut r = s.build();
    let outcome = r.cast(original).commit().stop_at_optional().resolve();
    assert!(outcome.events().iter().any(|event| matches!(event,
        GameEvent::CardsRevealed { player: P0, card_ids, card_names, .. }
            if card_ids.as_slice() == cards && card_names.as_slice() == top)));
    decide(&mut r, true);
    stack(&r, &[original]);
    bottom(&r, deeper, &cards);
}

// CR 202.3e + CR 608.2h: the departed spell still had X = 4 on the stack.
#[test]
fn countered_x_spell_supplies_both_quantities() {
    let (mut s, cards, deeper) = setup(19, 2, FOUR);
    let db = shared_card_db().unwrap();
    let x = s.add_real_card(P0, "Endless One", Zone::Hand, db);
    let counter = s.add_real_card(P1, "Counterspell", Zone::Hand, db);
    fund(&mut s, P0, &[ManaType::Colorless; 4]);
    fund(&mut s, P1, &[ManaType::Blue; 2]);
    let mut r = s.build();
    r.cast(x).x(4).commit();
    r.act(GameAction::PassPriority).unwrap();
    r.cast(counter).target_object(x).commit();
    r.resolve_top();
    assert_eq!(r.state().objects[&x].zone, Zone::Graveyard);
    r.resolve_top();
    decide(&mut r, true);
    offered(&r, &[cards[0], cards[3]]);
    r.act(GameAction::SelectCards { cards: vec![] }).unwrap();
    stack(&r, &[]);
    bottom(&r, deeper, &cards);
}

// CR 107.3b + CR 601.2f: Village Rites still needs a creature to sacrifice.
#[test]
fn free_x_is_zero_and_mandatory_costs_still_apply() {
    let (s, [one, rites, land, x], deeper) = setup(
        42,
        2,
        ["Llanowar Elves", "Village Rites", "Forest", "Endless One"],
    );
    let (mut r, original) = trigger(s);
    decide(&mut r, true);
    offered(&r, &[one, x]);
    r.act(GameAction::SelectCards { cards: vec![x] }).unwrap();
    stack(&r, &[original, x]);
    bottom(&r, deeper, &[one, rites, land]);
    // CR 704.5f: X is 0, so Endless One enters as a 0/0 and dies.
    r.resolve_top();
    stack(&r, &[original]);
    assert_eq!(r.state().objects[&x].zone, Zone::Graveyard);
}

// CR 202.3d + CR 709.3a: Discovery costs two and Dispersal costs five.
#[test]
fn only_the_cheap_half_can_be_cast() {
    let (s, [split, five, land, one], deeper) = setup(
        42,
        2,
        ["Discovery", "Serra Angel", "Forest", "Llanowar Elves"],
    );
    let (mut r, original) = trigger(s);
    assert_eq!(r.state().objects[&split].effective_mana_value(), 7);
    decide(&mut r, true);
    offered(&r, &[split, one]);
    r.act(GameAction::SelectCards { cards: vec![split] })
        .unwrap();
    stack(&r, &[original, split]);
    assert_eq!(r.state().objects[&split].name, "Discovery");
    assert_eq!(r.state().objects[&split].effective_mana_value(), 2);
    bottom(&r, deeper, &[five, land, one]);
}

// CR 603.2 + CR 702.34a: flashback casts from the graveyard.
#[test]
fn graveyard_cast_does_not_trigger() {
    let (mut s, cards, _) = setup(42, 2, FOUR);
    let spell = s.add_real_card(
        P0,
        "Think Twice",
        Zone::Graveyard,
        shared_card_db().unwrap(),
    );
    fund(&mut s, P0, &[ManaType::Blue; 3]);
    let mut r = s.build();
    r.cast(spell).commit();
    stack(&r, &[spell]);
    r.resolve_top();
    stack(&r, &[]);
    assert_eq!(r.state().objects[&spell].zone, Zone::Exile);
    assert_eq!(r.state().objects[&cards[0]].zone, Zone::Hand);
}

// CR 603.2 + CR 608.2d: the trigger exists but has no cards to offer.
#[test]
fn zero_does_not_reuse_a_previous_reveal() {
    let (mut s, cards, deeper) = setup(42, 2, FOUR);
    let zero = s.add_real_card(P0, "Memnite", Zone::Hand, shared_card_db().unwrap());
    let (mut r, _) = trigger(s);
    decide(&mut r, false);
    let before = bottom(&r, deeper, &cards);
    r.resolve_top();
    stack(&r, &[]);
    r.cast(zero).commit();
    assert_eq!(r.state().stack.len(), 2);
    for _ in 0..2 {
        let events = r.pass_holding_team().unwrap();
        assert!(!events
            .iter()
            .any(|e| matches!(e, GameEvent::CardsRevealed { .. })));
    }
    stack(&r, &[zero]);
    assert!(r.state().last_revealed_ids.is_empty());
    assert_eq!(library(&r), before);
}
