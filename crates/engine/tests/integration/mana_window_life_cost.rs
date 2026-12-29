//! CR 118.9d: Thalia adds {1} to the alternative cost of 2 life.
use engine::ai_support::{activates_mana_ability, legal_actions, legal_actions_full};
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::identifiers::ObjectId;
use engine::types::mana::ManaType;
use engine::types::phase::Phase;
use engine::types::zones::Zone::{self, Battlefield, Graveyard, Hand};
use engine::types::{
    actions::GameAction,
    events::GameEvent,
    game_state::{CastPaymentMode, WaitingFor},
    mana::ManaUnit,
};

struct Board {
    runner: GameRunner,
    sources: Vec<ObjectId>,
    spell: ObjectId,
    draw: ObjectId,
}

fn board(life: i32, tax: Option<&str>, sources: &[&str], floating: usize) -> Board {
    let s = GameScenario::new();
    board_in(s, "Revitalize", life, tax, sources, floating)
}

fn board_in(
    mut s: GameScenario,
    name: &str,
    life: i32,
    tax: Option<&str>,
    sources: &[&str],
    floating: usize,
) -> Board {
    let db = crate::support::shared_card_db().unwrap();
    s.at_phase(Phase::PreCombatMain).with_life(P0, life);
    s.add_real_card(P0, "Bolas's Citadel", Battlefield, db);
    if let Some(card) = tax {
        s.add_real_card(P1, card, Battlefield, db);
    }
    let sources = sources
        .iter()
        .map(|name| s.add_real_card(P0, name, Battlefield, db))
        .collect();
    let spell = s.add_real_card(P0, name, Zone::Library, db);
    let draw = s.add_real_card(P0, "Island", Zone::Library, db);
    s.with_mana_pool(
        P0,
        (0..floating)
            .map(|_| ManaUnit::new(ManaType::Colorless, ObjectId(0), false, vec![]))
            .collect(),
    );
    let mut runner = s.build();
    engine::game::rehydrate_game_from_card_db(runner.state_mut(), db);
    assert_eq!(runner.state().players[0].library[0], spell);
    Board {
        runner,
        sources,
        spell,
        draw,
    }
}
const TAX: Option<&str> = Some("Thalia, Guardian of Thraben");
const HENGE: &str = "The Great Henge";
const TALISMAN: &str = "Pristine Talisman";
impl Board {
    fn cast(&self, payment_mode: CastPaymentMode) -> GameAction {
        GameAction::CastSpell {
            object_id: self.spell,
            card_id: self.runner.state().objects[&self.spell].card_id,
            targets: vec![],
            payment_mode,
        }
    }
    fn offer(&self) -> Option<GameAction> {
        legal_actions(self.runner.state()).into_iter().find(
            |a| matches!(a, GameAction::CastSpell { object_id, .. } if *object_id == self.spell),
        )
    }
    fn pay(&mut self, select: impl Fn(&GameAction) -> bool) -> Vec<GameEvent> {
        let actions = legal_actions(self.runner.state());
        let action = actions.into_iter().find(select).unwrap();
        self.runner.act(action).unwrap().events
    }
    fn settle(&mut self) {
        let events = self.pay(|a| matches!(a, GameAction::PassPriority));
        self.assert_cast(&events);
    }
    fn assert_cast(&self, events: &[GameEvent]) {
        assert!(events.iter().any(
            |e| matches!(e, GameEvent::SpellCast { object_id, .. } if *object_id == self.spell)
        ));
    }
    fn accept(&mut self, mode: CastPaymentMode) {
        let action = self.offer().unwrap();
        assert_eq!(action, self.cast(mode));
        self.runner.act(action).unwrap();
    }
    fn start_talisman(&mut self) {
        self.accept(CastPaymentMode::Manual);
        self.window();
        self.tap(0);
    }
    fn tap(&mut self, index: usize) {
        let id = self.sources[index];
        let state = self.runner.state();
        let action = legal_actions_full(state).2[&id]
            .iter()
            .find(|a| activates_mana_ability(state, a))
            .unwrap()
            .clone();
        self.runner.act(action).unwrap();
        assert!(self.runner.state().objects[&id].tapped);
    }
    fn reject(&mut self) {
        assert!(self.offer().is_none());
        assert!(self.runner.act(self.cast(CastPaymentMode::Manual)).is_err());
        assert_eq!(self.runner.state().players[0].library[0], self.spell);
        assert!(self.runner.state().stack.is_empty());
    }
    fn window(&self) {
        let state = self.runner.state();
        assert!(matches!(
            state.waiting_for,
            WaitingFor::ManaPayment { player: P0, .. }
        ));
        let pending = state.pending_cast.as_ref().unwrap();
        assert_eq!(pending.payment_mode, CastPaymentMode::Manual);
        assert_eq!(pending.unpaid_spell_costs.len(), 1);
        assert_eq!(self.runner.life(P0), 1);
        assert!(self.sources.iter().all(|id| !state.objects[id].tapped));
        // CR 401.5: Citadel cannot reveal the next card during announcement.
        let view = engine::game::visibility::filter_state_for_viewer(state, P0);
        assert_eq!(view.objects[&self.draw].name, "Hidden Card");
    }
    fn finish(&mut self, mana: usize, spent: u32) {
        let state = self.runner.state();
        assert_eq!(state.stack[0].id, self.spell);
        assert_eq!(state.stack_paid_facts[&self.spell].actual_mana_spent, spent);
        assert!(state.pending_cast.is_none());
        assert_eq!(state.objects[&self.spell].zone, Zone::Stack);
        assert_eq!(self.runner.life(P0), 1);
        assert_eq!(state.players[0].mana_pool.total(), mana);
        self.runner.advance_until_stack_empty();
        let state = self.runner.state();
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(state.objects[&self.spell].zone, Graveyard);
        assert_eq!(self.runner.life(P0), 4);
        assert!(state.players[0].hand.contains(&self.draw));
    }
}

#[test]
fn citadel_library_cast() {
    for floating in [0, 1] {
        for mode in [CastPaymentMode::Manual, CastPaymentMode::Auto] {
            let mut b = board(1, TAX, &[HENGE], floating);
            assert_eq!(b.offer(), Some(b.cast(CastPaymentMode::Manual)));
            b.runner.act(b.cast(mode)).unwrap();
            b.window();
            b.tap(0);
            b.settle();
            b.finish(1 + floating, 1);
        }
    }
}

#[test]
fn tapped_henge_cannot_fund_citadel_cast() {
    for floating in [0, 1] {
        let mut b = board(1, TAX, &[HENGE], floating);
        let id = b.sources[0];
        b.runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
        b.reject();
    }
}

#[test]
fn citadel_emperion() {
    board(5, TAX, &[HENGE, "Platinum Emperion"], 1).reject();
    let b = board(5, TAX, &[HENGE], 1);
    assert_eq!(b.offer(), Some(b.cast(CastPaymentMode::Auto)));
}

#[test]
fn citadel_zero_has_no_window() {
    let mut b = board(1, None, &[HENGE], 0);
    b.reject();
    b.tap(0);
    let events = b.runner.act(b.offer().unwrap()).unwrap().events;
    b.assert_cast(&events);
    b.finish(2, 0);
}

#[test]
fn citadel_two_talismans() {
    let mut b = board(1, TAX, &[TALISMAN, TALISMAN], 0);
    b.start_talisman();
    round_trip(&mut b.runner);
    b.tap(1);
    b.settle();
    b.finish(1, 1);
}

#[test]
fn healthy_citadel_is_automatic() {
    for (tax, sources) in [
        (None, &[][..]),
        (TAX, &["Forest"][..]),
        (TAX, &["Sol Ring"][..]),
    ] {
        let mut b = board(20, tax, sources, 0);
        b.accept(CastPaymentMode::Auto);
        let state = b.runner.state();
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert!(state.pending_cast.is_none());
        assert_eq!(
            state.stack_paid_facts[&b.spell].actual_mana_spent,
            u32::from(tax.is_some())
        );
        assert_eq!(b.runner.life(P0), 18);
        assert!(b.sources.iter().all(|id| state.objects[id].tapped));
    }
}

fn round_trip(runner: &mut GameRunner) {
    use engine::types::game_state::{PersistedGameState, PersistedRestoreFinalization};
    let save = serde_json::to_vec(&PersistedGameState::capture(runner.state().clone())).unwrap();
    let state = serde_json::from_slice::<PersistedGameState>(&save)
        .unwrap()
        .prepare_for_restore(PersistedRestoreFinalization::DeferUntilRehydrated)
        .unwrap()
        .finalize_after_rehydration(|_| Ok(()))
        .unwrap();
    *runner = GameRunner::from_state(state);
}

#[test]
fn tax_source_leaves_during_payment() {
    let s = GameScenario::new_n_player(3, 7);
    let mut b = board_in(s, "Revitalize", 1, TAX, &[HENGE], 0);
    b.runner.act(b.offer().unwrap()).unwrap();
    b.runner.act(GameAction::Concede { player_id: P1 }).unwrap();
    assert!(b.runner.state().players[1].is_eliminated);
    b.window();
    b.tap(0);
    b.settle();
    b.finish(1, 1);
}

#[test]
fn archive_replaces_talisman_gain() {
    let mut b = board(1, TAX, &[TALISMAN, "Alhammarret's Archive"], 0);
    b.start_talisman();
    assert_eq!(b.runner.life(P0), 3);
    b.settle();
    assert_eq!(b.runner.life(P0), 1);
}

// CR 601.2g-h, 702.51a, 702.66a: the extra tax keeps the second
// payment necessary even after the Talisman supplies the missing life.
#[test]
fn other_payment_channels() {
    let db = crate::support::shared_card_db().unwrap();
    for (spell, mv, card, zone) in [
        ("Triplicate Spirits", 6, "Memnite", Battlefield),
        ("Treasure Cruise", 8, "Island", Graveyard),
    ] {
        let setup = |life, sources: &[&str]| {
            let mut s = GameScenario::new();
            let id = s.add_real_card(P0, card, zone, db);
            (board_in(s, spell, life, TAX, sources, 0), id)
        };
        setup(mv - 1, &[]).0.reject();
        for life in [20, mv - 1] {
            let short = life < mv;
            let extra = [TALISMAN, "Sphere of Resistance"];
            let (mut b, id) = setup(life, if short { &extra } else { &[] });
            let offer = b.offer().expect(spell);
            if short {
                assert_eq!(offer, b.cast(CastPaymentMode::Manual));
            }
            b.runner.act(offer).unwrap();
            if short {
                b.tap(0);
            }
            b.pay(|a| matches!(a, GameAction::TapForConvoke { object_id, .. } if *object_id == id));
            b.settle();
            assert_eq!(b.runner.state().players[0].is_eliminated, short);
        }
    }
}

#[test]
fn guide_does_not_add_a_payment_route() {
    let db = crate::support::shared_card_db().unwrap();
    let setup = |life, sources: &[&str]| {
        let mut s = GameScenario::new();
        let id = s.add_real_card(P0, "Simian Spirit Guide", Hand, db);
        (board_in(s, "Revitalize", life, TAX, sources, 0), id)
    };
    setup(1, &[]).0.reject();
    setup(1, &[TALISMAN, "Sphere of Resistance"]).0.reject();
    // Ordinary direct casts open payment, but no Guide activation is listed.
    for mode in [CastPaymentMode::Auto, CastPaymentMode::Manual] {
        let (mut b, id) = setup(20, &[]);
        assert!(b.offer().is_none());
        b.runner.act(b.cast(mode)).unwrap();
        let state = b.runner.state();
        assert!(matches!(state.waiting_for, WaitingFor::ManaPayment { .. }));
        assert!(!legal_actions_full(state).2.contains_key(&id));
    }
}

#[test]
fn future_sight_keeps_auto() {
    const SIGHT: &str = "Future Sight";
    let db = crate::support::shared_card_db().unwrap();
    for first in [SIGHT, "Bolas's Citadel"] {
        for grant in [SIGHT, "Bolas's Citadel"] {
            let mut s = GameScenario::new();
            let mut sources = vec![HENGE, "Plains", "Plains", "Plains"];
            if first == SIGHT {
                s.add_real_card(P0, SIGHT, Battlefield, db);
            } else {
                sources.push(SIGHT);
            }
            let mut b = board_in(s, "Revitalize", 1, TAX, &sources, 0);
            b.accept(CastPaymentMode::Auto);
            let state = b.runner.state();
            let WaitingFor::CastingVariantChoice { options, .. } = &state.waiting_for else {
                panic!("permission menu")
            };
            let index = options
                .iter()
                .position(|o| {
                    state.objects[&o.library_permission.as_ref().unwrap().source].name == grant
                })
                .unwrap();
            b.pay(|a| matches!(a, GameAction::ChooseCastingVariant { index: i } if *i == index));
            if grant == SIGHT {
                let state = b.runner.state();
                assert_eq!(state.stack_paid_facts[&b.spell].actual_mana_spent, 3);
                assert!(state.pending_cast.is_none());
            } else {
                b.window();
            }
        }
    }
}

#[test]
fn blood_pet_needs_consent() {
    let mut b = board(20, TAX, &["Blood Pet"], 0);
    b.accept(CastPaymentMode::AutoExceptSacrificialMana);
    assert!(
        matches!(&b.runner.state().waiting_for, WaitingFor::ManaSourceSelection { options, .. }
        if options.len() == 1 && options[0].source.object_id == b.sources[0])
    );
    assert_eq!(b.runner.state().objects[&b.sources[0]].zone, Battlefield);
    assert_eq!(b.runner.life(P0), 20);
}

#[test]
fn prairie_filters_talisman_mana() {
    let filter = [TALISMAN, "Sungrass Prairie", "Sphere of Resistance"];
    for sources in [&[TALISMAN][..], &filter] {
        let mut b = board(1, TAX, sources, 0);
        b.start_talisman();
        if sources.len() > 1 {
            b.tap(1);
            assert_eq!(b.runner.state().players[0].mana_pool.total(), 2);
        }
        b.settle();
        assert!(b.runner.state().players[0].is_eliminated);
    }
}
