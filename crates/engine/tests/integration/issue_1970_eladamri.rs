//! Issue #1970 — choose where to reveal one card, then test that card.
use crate::support::{
    advance_until_stack_empty_and_collect_events, assert_complete, restore, save, shared_card_db,
};
use engine::ai_support::candidate_actions;
use engine::game::coverage::card_face_coverage;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::visibility::{filter_events_for_viewer, filter_state_for_viewer};
use engine::types::ability::EffectKind;
use engine::types::actions::GameAction;
use engine::types::events::GameEvent;
use engine::types::game_state::{CastPaymentMode, PayCostKind, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const SOURCE: &str = "Eladamri, Korvecdal";
const BEARS: &str = "Grizzly Bears";
const LAND: &str = "Forest";
const HAND: &str = "a card from your hand";
const TOP: &str = "the top card of your library";

struct Table {
    runner: GameRunner,
    source: ObjectId,
    bolt: ObjectId,
    helpers: [ObjectId; 2],
    hand: Vec<ObjectId>,
    library: Vec<ObjectId>,
    events: Vec<GameEvent>,
}

fn table(hand: &[&str], library: &[&str]) -> Table {
    let db = shared_card_db().unwrap();
    let coverage = card_face_coverage(db.get_face_by_name(SOURCE).unwrap());
    assert!(coverage.is_supported(), "{:?}", coverage.gaps);
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let source = s.add_real_card(P0, SOURCE, Zone::Battlefield, db);
    let bolt = s.add_real_card(P1, "Lightning Bolt", Zone::Hand, db);
    s.with_mana_pool(P1, vec![ManaUnit::new(ManaType::Red, bolt, false, vec![])]);
    let helpers = [s.add_vanilla(P0, 1, 1), s.add_vanilla(P0, 2, 2)];
    s.with_mana_pool(
        P0,
        vec![ManaUnit::new(ManaType::Green, source, false, vec![])],
    );
    let hand = hand
        .iter()
        .map(|name| s.add_real_card(P0, name, Zone::Hand, db))
        .collect();
    let library = library
        .iter()
        .map(|name| s.add_real_card(P0, name, Zone::Library, db))
        .collect();
    Table {
        runner: s.build(),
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
            player: P0,
            kind: PayCostKind::TapCreatures { .. },
            choices,
            count: 2,
            min_count: 2,
            ..
        } = &self.runner.state().waiting_for
        else {
            panic!("tap cost: {:?}", self.runner.state().waiting_for)
        };
        assert_eq!(choices.len(), 2);
        assert!(self.helpers.iter().all(|id| choices.contains(id)));
        self.reload();
        assert!(self
            .runner
            .act(select(&[self.source, self.helpers[0]]))
            .is_err());
        self.act(select(&self.helpers));
        let state = self.runner.state();
        assert!(state.players[0].mana_pool.is_empty());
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
        let view = filter_state_for_viewer(self.runner.state(), P1);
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
            player: P0,
            branch_descriptions,
            ..
        } = &state.waiting_for
        else {
            panic!("source choice: {:?}", state.waiting_for)
        };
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
            player: P0,
            count: 1,
            up_to: false,
            cards,
            ..
        } = &state.waiting_for
        else {
            panic!("hand choice: {:?}", state.waiting_for)
        };
        assert_eq!(cards, &self.hand);
        let opponent = filter_state_for_viewer(state, P1);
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
        let public = filter_events_for_viewer(&self.events, state, P1);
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
            assert_eq!(reveals, [(P0, &vec![disclosed], &vec![name.to_owned()])]);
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
        assert_eq!(state.objects[&disclosed].controller, P0);
        let remaining = |ids: &[ObjectId]| {
            ids.iter()
                .copied()
                .filter(|&id| !moved || id != disclosed)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            state.library_of(P0).iter().copied().collect::<Vec<_>>(),
            remaining(&self.library)
        );
        assert_eq!(
            state.players[0].hand.iter().copied().collect::<Vec<_>>(),
            remaining(&self.hand)
        );
        let opponent = filter_state_for_viewer(state, P1);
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
