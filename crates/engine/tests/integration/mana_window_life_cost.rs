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
    fn activate(&mut self, id: ObjectId) {
        let state = self.runner.state();
        let action = legal_actions_full(state).2[&id]
            .iter()
            .find(|a| activates_mana_ability(state, a))
            .unwrap()
            .clone();
        self.runner.act(action).unwrap();
    }
    fn tap(&mut self, index: usize) {
        let id = self.sources[index];
        self.activate(id);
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

// CR 716.3a + CR 721.3a: the Adventure or Omen face pays its own mana value in life.
#[test]
fn adventure_and_omen_spells_use_the_mana_window() {
    use engine::types::game_state::{CastingVariant, StackEntryKind};
    let spell_face = GameAction::ChooseAdventureFace { creature: false };
    for (name, face, life, variant) in [
        (
            "Beanstalk Giant",
            "Fertile Footsteps",
            2,
            CastingVariant::Adventure,
        ),
        (
            "Marang River Regent",
            "Coil and Catch",
            3,
            CastingVariant::Omen,
        ),
    ] {
        for mode in [CastPaymentMode::Manual, CastPaymentMode::Auto] {
            let s = GameScenario::new();
            let mut b = board_in(s, name, life, TAX, &[HENGE], 0);
            let henge = b.sources[0];
            b.runner.state_mut().objects.get_mut(&henge).unwrap().tapped = true;
            b.reject();
            b.runner.state_mut().objects.get_mut(&henge).unwrap().tapped = false;
            assert_eq!(b.offer(), Some(b.cast(CastPaymentMode::Manual)));
            let choose = |b: &mut Board| {
                b.runner.act(b.cast(mode)).unwrap();
                assert_eq!(
                    legal_actions(b.runner.state())
                        .into_iter()
                        .filter(|a| matches!(a, GameAction::ChooseAdventureFace { .. }))
                        .collect::<Vec<_>>(),
                    vec![spell_face.clone()]
                );
                b.runner.act(spell_face.clone()).unwrap();
                assert!(matches!(
                    b.runner.state().waiting_for,
                    WaitingFor::ManaPayment { player: P0, .. }
                ));
            };
            choose(&mut b);
            b.runner.act(GameAction::CancelCast).unwrap();
            let state = b.runner.state();
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            assert_eq!(state.players[0].library[0], b.spell);
            assert_eq!(state.objects[&b.spell].name, name);
            choose(&mut b);
            b.tap(0);
            b.settle();
            let state = b.runner.state();
            assert_eq!(state.stack[0].id, b.spell);
            assert_eq!(state.objects[&b.spell].name, face);
            assert!(matches!(
                &state.stack[0].kind,
                StackEntryKind::Spell { casting_variant, .. } if *casting_variant == variant
            ));
            assert_eq!(state.stack_paid_facts[&b.spell].actual_mana_spent, 1);
            assert_eq!(b.runner.life(P0), 1);
        }
    }
}

const CHANNELS: [(&str, i32, &str, Zone); 2] = [
    ("Triplicate Spirits", 6, "Memnite", Battlefield),
    ("Treasure Cruise", 8, "Island", Graveyard),
];

// CR 601.2g: a life-only price gives no chance to activate the Henge.
#[test]
fn life_only_cast_skips_tap_payment() {
    let db = crate::support::shared_card_db().unwrap();
    for (spell, mv, card, zone) in CHANNELS {
        for life in [mv - 1, 20] {
            let mut s = GameScenario::new();
            let id = s.add_real_card(P0, card, zone, db);
            let mut b = board_in(s, spell, life, None, &[HENGE], 0);
            if life < mv {
                b.reject();
                b.tap(0);
            }
            let before = b.runner.life(P0);
            b.accept(CastPaymentMode::Auto);
            let state = b.runner.state();
            assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
            assert!(state.pending_cast.is_none());
            assert_eq!(state.stack[0].id, b.spell);
            assert_eq!(state.stack_paid_facts[&b.spell].actual_mana_spent, 0);
            assert_eq!(b.runner.life(P0), before - mv);
            assert_eq!(state.objects[&id].zone, zone);
            assert!(!state.objects[&id].tapped);
            assert_eq!(state.objects[&b.sources[0]].tapped, life < mv);
        }
    }
}

// CR 702.51a + CR 702.66a: one contributor covers only one more mana.
#[test]
fn tap_payment_requires_enough_contributors() {
    let db = crate::support::shared_card_db().unwrap();
    let sphere = "Sphere of Resistance";
    for (spell, mv, card, zone) in CHANNELS {
        let setup = |s, sources: &[&str]| board_in(s, spell, mv - 1, TAX, sources, 0);
        setup(GameScenario::new(), &[TALISMAN, sphere]).reject();
        // The search can prove that five Talismans don't pay six mana.
        let talismans = [[TALISMAN; 5], [sphere; 5]].concat();
        setup(GameScenario::new(), &talismans).reject();
        let mut s = GameScenario::new();
        s.add_real_card(P0, card, zone, db);
        setup(s, &[TALISMAN, sphere, sphere]).reject();
        if zone == Battlefield {
            let mut b = setup(GameScenario::new(), &[TALISMAN, sphere, card]);
            b.runner
                .state_mut()
                .objects
                .get_mut(&b.sources[2])
                .unwrap()
                .tapped = true;
            b.reject();
        }
    }

    // CR 601.2h: Ancient Tomb covers the mana with life the price needs.
    let source = |name| {
        let mut s = GameScenario::new();
        s.add_real_card(P0, "Memnite", Battlefield, db);
        let sources = [TALISMAN, name, sphere, sphere];
        board_in(s, "Triplicate Spirits", 5, TAX, &sources, 0)
    };
    source("Ancient Tomb").reject();
    assert!(source("Island").offer().is_some());

    // CR 702.66a: a mana ability can put new fuel in the graveyard.
    let sources = [TALISMAN, "Blood Pet", sphere, sphere];
    let mut b = board_in(GameScenario::new(), "Treasure Cruise", 7, TAX, &sources, 0);
    assert!(b.offer().is_some());
    b.runner.act(b.cast(CastPaymentMode::Manual)).unwrap();
    b.tap(0);
    let pet = b.sources[1];
    b.activate(pet);
    assert_eq!(b.runner.state().objects[&pet].zone, Graveyard);
    b.pay(|a| matches!(a, GameAction::TapForConvoke { object_id, .. } if *object_id == pet));
    b.settle();
    assert!(b.runner.state().players[0].is_eliminated);
}

// CR 605.1a: the Autogenerator's mana ability first puts a counter on it.
#[test]
fn autogenerator_helps_pay_a_convoke_spell() {
    let sphere = "Sphere of Resistance";
    let base = [TALISMAN, TALISMAN, "Memnite", sphere, sphere, sphere];
    let setup = |sources: &[&str]| {
        let s = GameScenario::new();
        board_in(s, "Triplicate Spirits", 5, TAX, sources, 0)
    };
    setup(&base).reject();
    let mut sources = base.to_vec();
    sources.push("Empowered Autogenerator");
    let mut b = setup(&sources);
    // It enters tapped.
    b.reject();
    let id = b.sources[6];
    b.runner.state_mut().objects.get_mut(&id).unwrap().tapped = false;
    b.accept(CastPaymentMode::Manual);
    for index in [0, 1, 6] {
        b.tap(index);
    }
    b.pay(|a| matches!(a, GameAction::ChooseManaColor { .. }));
    let memnite = b.sources[2];
    b.pay(|a| matches!(a, GameAction::TapForConvoke { object_id, .. } if *object_id == memnite));
    b.settle();
    let state = b.runner.state();
    assert_eq!(state.stack[0].id, b.spell);
    assert_eq!(b.runner.life(P0), 1);
}

// CR 605.2 + CR 702.66a: the Shrine adds no mana without a counter, but its
// sacrifice puts it in the graveyard for delve.
#[test]
fn empty_shrine_is_fuel_for_delve() {
    let sphere = "Sphere of Resistance";
    let base = [TALISMAN, TALISMAN, sphere, sphere];
    let setup = |sources: &[&str]| {
        let s = GameScenario::new();
        board_in(s, "Treasure Cruise", 7, TAX, sources, 0)
    };
    setup(&base).reject();
    let mut b = setup(&[&base[..], &["Shrine of Boundless Growth"]].concat());
    b.accept(CastPaymentMode::Manual);
    b.tap(0);
    b.tap(1);
    let shrine = b.sources[4];
    b.activate(shrine);
    assert_eq!(b.runner.state().players[0].mana_pool.total(), 2);
    b.pay(|a| matches!(a, GameAction::TapForConvoke { object_id, .. } if *object_id == shrine));
    b.settle();
    let state = b.runner.state();
    assert_eq!(state.stack[0].id, b.spell);
    assert_eq!(state.objects[&shrine].zone, Zone::Exile);
    assert_eq!(b.runner.life(P0), 1);
}

// CR 601.2g-h: the Talisman supplies the missing life before settlement.
#[test]
fn other_payment_channels() {
    let db = crate::support::shared_card_db().unwrap();
    for (spell, mv, card, zone) in CHANNELS {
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
