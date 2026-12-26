//! Issue #1970 — choose where to reveal one card, then test that card.
use crate::support::{
    advance_until_stack_empty_and_collect_events, assert_complete, restore, save, shared_card_db,
};
use engine::ai_support::candidate_actions;
use engine::game::ability_utils::build_resolved_from_def;
use engine::game::coverage::card_face_coverage;
use engine::game::effects::resolve_ability_chain;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::types::ability::{ChooseOneOfKind, Effect, EffectKind, ResolvedAbility, TargetRef};
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::format::FormatConfig;
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const SOURCE: &str = "Eladamri, Korvecdal";
const BEARS: &str = "Grizzly Bears";
const LAND: &str = "Forest";
const HAND: &str = "a card from your hand";
const TOP: &str = "the top card of your library";

struct Table {
    runner: GameRunner,
    seat: PlayerId,
    opponent: PlayerId,
    source: ObjectId,
    bolt: ObjectId,
    helpers: [ObjectId; 2],
    hand: Vec<ObjectId>,
    library: Vec<ObjectId>,
    events: Vec<GameEvent>,
}

fn table(hand: &[&str], library: &[&str]) -> Table {
    table_for(GameScenario::new(), P0, hand, library)
}

fn table_for(mut s: GameScenario, seat: PlayerId, hand: &[&str], library: &[&str]) -> Table {
    let opponent = if seat == P0 { P1 } else { P0 };
    let db = shared_card_db().unwrap();
    let coverage = card_face_coverage(db.get_face_by_name(SOURCE).unwrap());
    assert!(coverage.is_supported(), "{:?}", coverage.gaps);
    s.at_phase(Phase::PreCombatMain);
    let source = s.add_real_card(seat, SOURCE, Zone::Battlefield, db);
    let bolt = s.add_real_card(opponent, "Lightning Bolt", Zone::Hand, db);
    s.with_mana_pool(
        opponent,
        vec![ManaUnit::new(ManaType::Red, bolt, false, vec![])],
    );
    let helpers = std::array::from_fn(|_| s.add_real_card(seat, BEARS, Zone::Battlefield, db));
    s.with_mana_pool(
        seat,
        vec![ManaUnit::new(ManaType::Green, source, false, vec![])],
    );
    let hand = hand
        .iter()
        .map(|name| s.add_real_card(seat, name, Zone::Hand, db))
        .collect();
    let library = library
        .iter()
        .map(|name| s.add_real_card(P0, name, Zone::Library, db))
        .collect();
    let mut runner = s.build();
    let state = runner.state_mut();
    state.active_player = seat;
    state.priority_player = seat;
    state.waiting_for = WaitingFor::Priority { player: seat };
    Table {
        runner,
        seat,
        opponent,
        source,
        bolt,
        helpers,
        hand,
        library,
        events: vec![],
    }
}

fn select(cards: &[ObjectId]) -> GameAction {
    GameAction::SelectCards {
        cards: cards.to_vec(),
    }
}

impl Table {
    fn activation(&self) -> GameAction {
        GameAction::ActivateAbility {
            source_id: self.source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        }
    }

    fn act(&mut self, action: GameAction) {
        self.events.extend(self.runner.act(action).unwrap().events);
    }

    fn reload(&mut self) {
        self.runner = GameRunner::from_state(restore(&save(&self.runner)).unwrap());
    }

    // CR 602.2b: pay green and tap three distinct creatures before resolution.
    fn activate(&mut self) {
        self.act(self.activation());
        let WaitingFor::PayCost {
            player,
            kind: PayCostKind::TapCreatures { .. },
            choices,
            count: 2,
            min_count: 2,
            ..
        } = &self.runner.state().waiting_for
        else {
            panic!("tap cost: {:?}", self.runner.state().waiting_for)
        };
        assert_eq!(*player, self.seat);
        assert_eq!(choices.len(), 2);
        assert!(self.helpers.iter().all(|id| choices.contains(id)));
        self.reload();
        assert!(self
            .runner
            .act(select(&[self.source, self.helpers[0]]))
            .is_err());
        self.act(select(&self.helpers));
        let state = self.runner.state();
        assert!(state.players[self.seat.0 as usize].mana_pool.is_empty());
        assert!(self
            .helpers
            .iter()
            .chain([&self.source])
            .all(|id| state.objects[id].tapped));
        assert_eq!(state.stack.len(), 1);
    }

    fn resolve(&mut self) {
        self.events
            .extend(advance_until_stack_empty_and_collect_events(
                &mut self.runner,
            ));
        assert_eq!(
            self.events
                .iter()
                .filter(|event| matches!(event, GameEvent::EffectResolved {
            kind: EffectKind::ChooseOneOf, source_id, .. } if *source_id == self.source))
                .count(),
            1
        );
    }

    fn assert_private(&self) {
        assert!(!self
            .events
            .iter()
            .any(|e| matches!(e, GameEvent::CardsRevealed { .. })));
        let view = filter_state_for_viewer(self.runner.state(), self.opponent);
        for id in self.hand.iter().chain(&self.library) {
            assert_eq!(view.objects[id].name, "Hidden Card");
        }
    }

    // CR 608.2d: only a zone with a card in it is offered.
    fn choose_source(&mut self, source: &str) {
        self.assert_private();
        self.reload();
        self.assert_private();
        let state = self.runner.state();
        let WaitingFor::ChooseOneOfBranch {
            player,
            branch_descriptions,
            ..
        } = &state.waiting_for
        else {
            panic!("source choice: {:?}", state.waiting_for)
        };
        assert_eq!(*player, self.seat);
        let mut offered = vec![];
        if !self.hand.is_empty() {
            offered.push(HAND);
        }
        if !self.library.is_empty() {
            offered.push(TOP);
        }
        assert_eq!(branch_descriptions, &offered);
        let index = offered.iter().position(|label| *label == source).unwrap();
        let actions = candidate_actions(state);
        for index in 0..offered.len() {
            assert!(actions
                .iter()
                .any(|a| a.action == GameAction::ChooseBranch { index }));
        }
        assert!(self
            .runner
            .act(GameAction::ChooseBranch {
                index: offered.len()
            })
            .is_err());
        self.act(GameAction::ChooseBranch { index });
    }

    fn choose_hand(&mut self, index: usize) {
        self.assert_private();
        self.reload();
        self.assert_private();
        let state = self.runner.state();
        let WaitingFor::ChooseFromZoneChoice {
            player,
            count: 1,
            up_to: false,
            cards,
            ..
        } = &state.waiting_for
        else {
            panic!("hand choice: {:?}", state.waiting_for)
        };
        assert_eq!(*player, self.seat);
        assert_eq!(cards, &self.hand);
        let opponent = filter_state_for_viewer(state, self.opponent);
        assert!(
            matches!(opponent.waiting_for, WaitingFor::ChooseFromZoneChoice { cards, .. }
            if cards == vec![ObjectId(0); self.hand.len()])
        );
        let actions = candidate_actions(state);
        for &id in &self.hand {
            assert!(actions.iter().any(|a| a.action == select(&[id])));
        }
        for invalid in [
            select(&[]),
            select(&[self.source]),
            select(&[self.hand[0], self.hand[index]]),
        ] {
            assert!(self.runner.act(invalid).is_err());
        }
        self.act(select(&[self.hand[index]]));
    }

    // CR 701.20a-b + CR 110.2a: disclosure is public even when the card stays put.
    fn check(&self, disclosed: ObjectId, name: &str, origin: Zone, destination: Zone) {
        let state = self.runner.state();
        assert_complete(state);
        assert!(state.resolution_stack.is_empty());
        let public = filter_events_for_viewer(&self.events, state, self.opponent);
        for events in [&self.events, &public] {
            let reveals: Vec<_> = events
                .iter()
                .filter_map(|e| match e {
                    GameEvent::CardsRevealed {
                        player,
                        card_ids,
                        card_names,
                        ..
                    } => Some((*player, card_ids, card_names)),
                    _ => None,
                })
                .collect();
            assert_eq!(
                reveals,
                [(self.seat, &vec![disclosed], &vec![name.to_owned()])]
            );
        }
        let moved = destination == Zone::Battlefield;
        let moves: Vec<_> = self
            .events
            .iter()
            .filter_map(|e| match e {
                GameEvent::ZoneChanged {
                    object_id,
                    from,
                    to,
                    ..
                } if self.hand.contains(object_id) || self.library.contains(object_id) => {
                    Some((*object_id, *from, *to))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            moves,
            moved
                .then_some((disclosed, Some(origin), destination))
                .into_iter()
                .collect::<Vec<_>>()
        );
        assert_eq!(state.objects[&disclosed].zone, destination);
        assert_eq!(state.objects[&disclosed].controller, self.seat);
        let remaining = |ids: &[ObjectId]| {
            ids.iter()
                .copied()
                .filter(|&id| !moved || id != disclosed)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            state
                .library_of(self.seat)
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            remaining(&self.library)
        );
        assert_eq!(
            state.players[self.seat.0 as usize]
                .hand
                .iter()
                .copied()
                .collect::<Vec<_>>(),
            remaining(&self.hand)
        );
        let opponent = filter_state_for_viewer(state, self.opponent);
        for id in self
            .hand
            .iter()
            .chain(&self.library)
            .filter(|&&id| id != disclosed)
        {
            assert_eq!(opponent.objects[id].name, "Hidden Card");
        }
    }
}

// CR 110.2a: P1 puts the creature onto the battlefield even though P0 owns the pile.
#[test]
fn second_seat_controls_the_creature_revealed_from_the_shared_library() {
    let scenario = GameScenario::new_with_format(FormatConfig::dandan(), 2, 11);
    let mut t = table_for(scenario, P1, &[], &[BEARS, LAND, LAND]);
    let top = t.library[0];
    let state = t.runner.state();
    assert!(state.players[1].library.is_empty());
    assert!(state.library_of(P1).iter().eq(&t.library));
    assert_eq!(state.objects[&top].owner, P0);
    t.activate();
    t.resolve();
    t.choose_source(TOP);
    t.check(top, BEARS, Zone::Library, Zone::Battlefield);
    let state = t.runner.state();
    assert_eq!(state.objects[&top].owner, P0);
    assert_eq!(state.library_of(P0), state.library_of(P1));
}

#[test]
fn second_seat_controls_the_creature_revealed_from_hand() {
    let scenario = GameScenario::new_with_format(FormatConfig::dandan(), 2, 11);
    let mut t = table_for(scenario, P1, &[LAND, BEARS], &[LAND]);
    t.activate();
    t.resolve();
    t.choose_source(HAND);
    t.choose_hand(1);
    t.check(t.hand[1], BEARS, Zone::Hand, Zone::Battlefield);
}

fn reveal_ability(source: ObjectId) -> ResolvedAbility {
    let face = shared_card_db().unwrap().get_face_by_name(SOURCE).unwrap();
    build_resolved_from_def(&face.abilities[0], source, P0)
}

// CR 608.2d: the hand-or-top restriction is specific to ordinary choices.
// Synthetic: no printed card makes this choice villainous; the nearest is
// Eladamri, Korvecdal.
#[test]
fn villainous_choice_keeps_both_branches_with_empty_zones() {
    let mut t = table(&[], &[]);
    let mut ability = reveal_ability(t.source);
    let Effect::ChooseOneOf { kind, .. } = &mut ability.effect else {
        panic!("{ability:?}")
    };
    *kind = ChooseOneOfKind::Villainous;
    let state = t.runner.state_mut();
    resolve_ability_chain(state, &ability, &mut vec![], 0).unwrap();
    let WaitingFor::ChooseOneOfBranch { branches, .. } = &state.waiting_for else {
        panic!("source choice: {:?}", state.waiting_for)
    };
    assert_eq!(branches.len(), 2);
}

// CR 608.2c: an empty reveal cannot supply the earlier target to the move.
// Synthetic: no printed card gives this choice an earlier target; the nearest
// is Eladamri, Korvecdal.
#[test]
fn an_impossible_reveal_does_not_move_an_earlier_target() {
    let db = shared_card_db().unwrap();
    let mut s = GameScenario::new();
    let source = s.add_real_card(P0, SOURCE, Zone::Battlefield, db);
    let earlier = s.add_real_card(P0, BEARS, Zone::Graveyard, db);
    let mut ability = reveal_ability(source);
    ability.set_unpinned_targets(vec![TargetRef::Object(earlier)]);
    let mut runner = s.build();
    let state = runner.state_mut();
    let mut events = vec![];
    resolve_ability_chain(state, &ability, &mut events, 0).unwrap();
    assert!(events.iter().any(|event| matches!(
        event,
        GameEvent::EffectResolved {
            kind: EffectKind::ChooseOneOf,
            ..
        }
    )));
    assert_complete(state);
    assert_eq!(state.objects[&earlier].zone, Zone::Graveyard);
}

#[test]
fn hand_creature_keeps_the_nonfirst_pick() {
    let mut t = table(&[LAND, BEARS], &[LAND, BEARS]);
    t.activate();
    t.resolve();
    t.choose_source(HAND);
    t.choose_hand(1);
    t.check(t.hand[1], BEARS, Zone::Hand, Zone::Battlefield);
}

#[test]
fn hand_land_is_public_but_stays_in_hand() {
    let mut t = table(&[BEARS, LAND], &[BEARS, LAND]);
    t.activate();
    t.resolve();
    t.choose_source(HAND);
    t.choose_hand(1);
    t.check(t.hand[1], LAND, Zone::Hand, Zone::Hand);
}

#[test]
fn top_land_stays_above_the_second_card() {
    let mut t = table(&[BEARS], &[LAND, BEARS]);
    t.activate();
    t.resolve();
    t.choose_source(TOP);
    t.check(t.library[0], LAND, Zone::Library, Zone::Library);
}

// CR 205.2b: a land creature qualifies. This instruction never casts it.
#[test]
fn top_creature_enters_including_a_land_creature() {
    for name in [BEARS, "Dryad Arbor"] {
        let mut t = table(&[LAND], &[name, LAND]);
        t.activate();
        t.resolve();
        t.choose_source(TOP);
        t.check(t.library[0], name, Zone::Library, Zone::Battlefield);
    }
}

#[test]
fn empty_library_offers_only_the_hand() {
    let mut t = table(&[BEARS], &[]);
    t.activate();
    t.resolve();
    t.choose_source(HAND);
    t.choose_hand(0);
    t.check(t.hand[0], BEARS, Zone::Hand, Zone::Battlefield);
}

#[test]
fn empty_hand_offers_only_the_top() {
    let mut t = table(&[], &[BEARS, LAND]);
    t.activate();
    t.resolve();
    t.choose_source(TOP);
    t.check(t.library[0], BEARS, Zone::Library, Zone::Battlefield);
}

#[test]
fn no_cards_reveals_and_moves_nothing() {
    let mut t = table(&[], &[]);
    t.activate();
    t.resolve();
    assert_complete(t.runner.state());
    assert!(t.runner.state().resolution_stack.is_empty());
    assert!(!t.events.iter().any(|event| matches!(
        event,
        GameEvent::CardsRevealed { .. } | GameEvent::ZoneChanged { .. }
    )));
}

// CR 602.1b + CR 602.5: priority on another player's turn is insufficient.
#[test]
fn wrong_turn_cannot_activate() {
    let mut t = table(&[BEARS], &[LAND]);
    t.runner.state_mut().active_player = P1;
    assert!(t.runner.act(t.activation()).is_err());
    assert_complete(t.runner.state());
    assert!(!t.runner.state().objects[&t.source].tapped);
    assert_eq!(t.runner.state().players[0].mana_pool.total(), 1);
}

// CR 113.7a + CR 701.20e: the ability survives the source, its private look does not.
#[test]
fn removal_in_response_leaves_a_blind_top_choice() {
    let mut t = table(&[LAND], &[BEARS, LAND]);
    t.activate();
    assert_eq!(
        filter_state_for_viewer(t.runner.state(), P0).objects[&t.library[0]].name,
        BEARS
    );
    t.act(GameAction::PassPriority);
    t.runner.cast(t.bolt).target_object(t.source).commit();
    assert_eq!(t.runner.state().stack.len(), 2);
    t.resolve();
    assert_eq!(t.runner.state().objects[&t.source].zone, Zone::Graveyard);
    assert_eq!(
        filter_state_for_viewer(t.runner.state(), P0).objects[&t.library[0]].name,
        "Hidden Card"
    );
    t.choose_source(TOP);
    t.check(t.library[0], BEARS, Zone::Library, Zone::Battlefield);
}
