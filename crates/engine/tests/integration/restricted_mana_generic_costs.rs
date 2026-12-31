//! "This mana can't be spent to pay generic mana costs." (Jegantha, the
//! Wellspring; The Rebellious Intelligence).
//!
//! CR 106.6: mana can carry a restriction on how it may be spent. This one names
//! a kind of mana symbol rather than a payment, so it applies to every cost the
//! mana meets: spells, abilities, special actions and resolution payments alike.
//! CR 107.4b: a numeric symbol, and {X}, are generic mana. CR 107.4e gives a
//! {2/W} symbol a generic half, and rulings call {S} (CR 107.4h) a generic mana
//! symbol.
//!
//! Every row plays printed cards from the shared card database and produces the
//! restricted mana by activating the printed ability.

use std::collections::VecDeque;

use engine::game::casting::{can_activate_ability_now, can_cast_object_now};
use engine::game::companion::can_activate_companion;
use engine::game::deck_loading::DeckEntry;
use engine::game::derived_views::derive_views;
use engine::game::mana_sources::{
    activatable_mana_actions_for_player, activatable_mana_source_selections,
    produced_mana_for_action,
};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{is_mana_ability, AbilityKind, TargetRef};
use engine::types::actions::GameAction;
use engine::types::counter::parse_counter_type;
use engine::types::display_only::DisplayOnly;
use engine::types::game_state::{
    CastPaymentMode, ManaChoice, ShardChoice, ShardOptions, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{
    ManaCost, ManaPipId, ManaRestriction, ManaSupertype, ManaType, ManaUnit,
};
use engine::types::phase::Phase;
use engine::types::player::{CompanionInfo, PlayerId};
use engine::types::zones::Zone;

use crate::support::shared_card_db;

use ManaType::{Black, Blue, Colorless, Green, Red, White};

const B: Zone = Zone::Battlefield;
const H: Zone = Zone::Hand;
const JEGANTHA: &str = "Jegantha, the Wellspring";
const INTELLIGENCE: &str = "The Rebellious Intelligence";

struct Table {
    r: GameRunner,
    ids: Vec<(PlayerId, &'static str, ObjectId)>,
}

/// A main-phase table of real cards. Permanents are untapped and have been under
/// their controller's control since an earlier turn.
fn table(cards: &[(&'static str, Zone)]) -> Table {
    let cards: Vec<_> = cards.iter().map(|(n, z)| (P0, *n, *z)).collect();
    table_for(Phase::PreCombatMain, &cards)
}

fn table_for(phase: Phase, cards: &[(PlayerId, &'static str, Zone)]) -> Table {
    let db = shared_card_db().expect("card db");
    let mut s = GameScenario::new();
    s.at_phase(phase);
    let ids: Vec<_> = cards
        .iter()
        .map(|(p, name, zone)| (*p, *name, s.add_real_card(*p, name, *zone, db)))
        .collect();
    for player in [P0, P1] {
        for _ in 0..5 {
            s.add_real_card(player, "Wastes", Zone::Library, db);
        }
    }
    let mut r = s.build();
    for (_, name, id) in &ids {
        let object = r.state_mut().objects.get_mut(id).unwrap();
        object.tapped = false;
        // CR 107.3g: {X} is 0 while Walking Ballista enters any way but by its
        // cost, so it needs a counter to be on the battlefield at all.
        if *name == "Walking Ballista" {
            object
                .counters_mut(Reader::Outside)
                .insert(parse_counter_type("P1P1"), 1);
        }
    }
    engine::game::layers::flush_layers(r.state_mut());
    Table { r, ids }
}

impl Table {
    fn id(&self, name: &str) -> ObjectId {
        self.nth(name, 0)
    }

    fn nth(&self, name: &str, n: usize) -> ObjectId {
        self.ids
            .iter()
            .filter(|(_, card, _)| *card == name)
            .nth(n)
            .unwrap_or_else(|| panic!("no {name} #{n}"))
            .2
    }

    fn zone(&self, name: &str) -> Zone {
        self.r.state().objects[&self.id(name)].zone
    }

    fn tapped(&self, name: &str) -> bool {
        self.r.state().objects[&self.id(name)].tapped
    }

    /// How many of `names`, listed with repeats, are tapped.
    fn tapped_of(&self, names: &[&str]) -> usize {
        names
            .iter()
            .enumerate()
            .filter(|&(i, name)| {
                let copy = names[..i].iter().filter(|other| *other == name).count();
                self.r.state().objects[&self.nth(name, copy)].tapped
            })
            .count()
    }

    fn act(&mut self, action: GameAction) {
        self.try_act(action.clone())
            .unwrap_or_else(|e| panic!("{action:?}: {e}"));
    }

    fn try_act(&mut self, action: GameAction) -> Result<(), String> {
        self.r.act(action).map(|_| ()).map_err(|e| format!("{e:?}"))
    }

    fn units(&self, player: PlayerId) -> Vec<ManaUnit> {
        self.r.state().players[player.0 as usize]
            .mana_pool
            .units()
            .collect()
    }

    /// The colors of `player`'s mana that can't pay generic costs, then of the rest.
    fn pool_of(&self, player: PlayerId) -> (Vec<ManaType>, Vec<ManaType>) {
        let (typed, free): (Vec<_>, Vec<_>) = self
            .units(player)
            .into_iter()
            .partition(|u| u.restrictions[..] == [ManaRestriction::CannotPayGeneric]);
        let colors = |units: Vec<ManaUnit>| {
            let mut colors: Vec<_> = units.iter().map(|u| u.color).collect();
            colors.sort_by_key(|c| {
                [White, Blue, Black, Red, Green, Colorless]
                    .iter()
                    .position(|x| x == c)
            });
            colors
        };
        assert!(free.iter().all(|u| u.restrictions.is_empty()));
        (colors(typed), colors(free))
    }

    fn pool(&self) -> (Vec<ManaType>, Vec<ManaType>) {
        self.pool_of(P0)
    }

    /// The pool unit of `color` that is (or isn't) barred from generic costs.
    fn pip(&self, color: ManaType, typed_only: bool) -> ManaPipId {
        self.units(P0)
            .iter()
            .find(|u| u.color == color && u.restrictions.is_empty() != typed_only)
            .expect("pool unit")
            .pip_id
    }

    /// Mana a named land already produced.
    fn float(&mut self, land: &'static str, count: usize) {
        self.float_for(P0, land, count);
    }

    fn float_for(&mut self, player: PlayerId, land: &'static str, count: usize) {
        let color = match land {
            "Plains" => White,
            "Island" => Blue,
            "Swamp" => Black,
            "Mountain" => Red,
            "Forest" => Green,
            other => panic!("{other} is not a basic land"),
        };
        for _ in 0..count {
            let _ = self
                .r
                .state_mut()
                .add_mana_to_pool(player, ManaUnit::new(color, ObjectId(0), false, vec![]));
        }
    }

    /// Keep only the restricted mana of these colors, as if the rest were spent.
    fn keep_typed(&mut self, colors: &[ManaType]) {
        self.r.state_mut().players[0]
            .mana_pool
            .retain_shapes(|s| s.restrictions.is_empty() || colors.contains(&s.color));
    }

    /// Activate a printed five-color ability, and check that the mana it adds is
    /// the restricted mana this file is about.
    fn tap(&mut self, name: &str) {
        let id = self.id(name);
        let player = self.r.state().objects[&id].controller;
        let before = self.pool_of(player).0.len();
        let ability_index = self.r.state().objects[&id]
            .abilities
            .iter()
            .position(is_mana_ability)
            .expect("printed mana ability");
        self.act(GameAction::ActivateAbility {
            source_id: id,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        });
        assert_eq!(
            self.pool_of(player).0.len(),
            before + 5,
            "{name}'s mana must carry the generic-cost restriction"
        );
    }

    /// Tap `count` Forests for mana, one player action each.
    fn tap_forests(&mut self, count: usize) {
        for n in 0..count {
            let land = self.nth("Forest", n);
            let selection = activatable_mana_source_selections(self.r.state(), P0)
                .into_iter()
                .find(|selection| selection.source.object_id == land)
                .expect("an untapped Forest");
            self.act(GameAction::TapLandForMana {
                selection,
                payment_mode: CastPaymentMode::Auto,
            });
        }
    }

    /// The activated ability whose printed text starts with `cost`.
    fn ability(&self, name: &str, cost: &str) -> usize {
        self.r.state().objects[&self.id(name)]
            .abilities
            .iter()
            .position(|a| {
                a.kind == AbilityKind::Activated
                    && a.description
                        .as_deref()
                        .is_some_and(|d| d.starts_with(cost))
            })
            .unwrap_or_else(|| panic!("{name} has no {cost} ability"))
    }

    fn can_activate(&self, name: &str, index: usize) -> bool {
        can_activate_ability_now(self.r.state(), P0, self.id(name), index)
    }

    fn try_activate(
        &mut self,
        name: &str,
        index: usize,
        targets: &[ObjectId],
    ) -> Result<(), String> {
        self.try_act(GameAction::ActivateAbility {
            source_id: self.id(name),
            ability_index: index,
            payment_mode: CastPaymentMode::Auto,
        })?;
        let targets: Vec<_> = targets.iter().map(|t| TargetRef::Object(*t)).collect();
        self.announce(None, &targets)
    }

    /// The ability is neither offered nor accepted, and trying costs nothing.
    fn assert_activation_refused(&mut self, name: &str, index: usize, targets: &[ObjectId]) {
        assert!(
            !self.can_activate(name, index),
            "{name} must not be offered"
        );
        let pool = self.pool();
        assert!(self.try_activate(name, index, targets).is_err());
        assert_eq!(self.pool(), pool);
    }

    fn can_cast(&self, name: &str) -> bool {
        can_cast_object_now(self.r.state(), P0, self.id(name))
    }

    fn try_cast(
        &mut self,
        name: &str,
        payment_mode: CastPaymentMode,
        x: Option<u32>,
        targets: &[TargetRef],
    ) -> Result<(), String> {
        let object_id = self.id(name);
        let card_id = self.r.state().objects[&object_id].card_id;
        self.try_act(GameAction::CastSpell {
            object_id,
            card_id,
            targets: vec![],
            payment_mode,
        })?;
        self.announce(x, targets)
    }

    /// Answer the announcement's {X} and targets, in order; stop at the first
    /// other prompt.
    fn announce(&mut self, x: Option<u32>, targets: &[TargetRef]) -> Result<(), String> {
        let mut targets: VecDeque<_> = targets.iter().cloned().collect();
        for _ in 0..16 {
            let action = match (&self.r.state().waiting_for, x) {
                (WaitingFor::ChooseXValue { .. }, Some(value)) => GameAction::ChooseX { value },
                (WaitingFor::TargetSelection { .. }, _) => GameAction::ChooseTarget {
                    target: targets.pop_front(),
                },
                _ => return Ok(()),
            };
            self.try_act(action)?;
        }
        panic!(
            "announcement did not finish: {:?}",
            self.r.state().waiting_for
        )
    }

    /// Cast with automatic payment and leave the spell on the stack.
    fn cast(&mut self, name: &str, targets: &[TargetRef]) {
        assert!(self.can_cast(name), "{name} must be offered");
        self.try_cast(name, CastPaymentMode::Auto, None, targets)
            .unwrap_or_else(|e| panic!("cast {name}: {e}"));
        self.assert_cast(name);
    }

    fn assert_cast(&self, name: &str) {
        assert!(
            matches!(self.r.state().waiting_for, WaitingFor::Priority { .. }),
            "{name}'s payment must be complete, got {:?}",
            self.r.state().waiting_for
        );
        assert_eq!(self.zone(name), Zone::Stack);
    }

    /// The spell is neither offered nor accepted, and trying costs nothing.
    fn assert_cast_refused(&mut self, name: &str) {
        assert!(!self.can_cast(name), "{name} must not be offered");
        let pool = self.pool();
        let result = self.try_cast(name, CastPaymentMode::Auto, None, &[]);
        assert!(result.is_err(), "{name}: {:?}", self.r.state().waiting_for);
        assert_eq!(self.zone(name), H);
        assert_eq!(self.pool(), pool);
    }

    fn resolve_stack(&mut self) {
        self.r.advance_until_stack_empty();
    }

    /// The largest {X} the announcement offers.
    fn max_x(&mut self, name: &str) -> u32 {
        self.try_cast(name, CastPaymentMode::Auto, None, &[TargetRef::Player(P1)])
            .unwrap_or_else(|e| panic!("announce {name}: {e}"));
        match &self.r.state().waiting_for {
            WaitingFor::ChooseXValue { max, .. } => *max,
            other => panic!("{name} must ask for X, got {other:?}"),
        }
    }

    fn cast_manual(&mut self, name: &str, targets: &[TargetRef]) {
        self.try_cast(name, CastPaymentMode::Manual, None, targets)
            .unwrap_or_else(|e| panic!("cast {name}: {e}"));
        assert!(
            matches!(self.r.state().waiting_for, WaitingFor::ManaPayment { .. }),
            "{name}: {:?}",
            self.r.state().waiting_for
        );
    }

    fn pin(&mut self, color: ManaType, typed_only: bool) {
        let pip_id = self.pip(color, typed_only);
        self.act(GameAction::SpendPoolMana { pip_id });
    }

    /// Sacrifice `creature` to `altar`; `color` answers Phyrexian Altar's choice.
    fn sacrifice_to(&mut self, altar: &str, creature: &str, color: Option<ManaType>) {
        self.act(GameAction::ActivateAbility {
            source_id: self.id(altar),
            ability_index: self.ability(altar, "Sacrifice"),
            payment_mode: CastPaymentMode::Auto,
        });
        self.act(GameAction::SelectCards {
            cards: vec![self.id(creature)],
        });
        if let Some(color) = color {
            self.choose_color(color);
        }
    }

    fn choose_color(&mut self, color: ManaType) {
        self.act(GameAction::ChooseManaColor {
            choice: ManaChoice::SingleColor(color),
            count: 1,
        });
    }

    fn remaining(&self) -> Option<ManaCost> {
        derive_views(self.r.state(), Some(P0)).pending_payment_remaining
    }
}

/// CR 107.4b: {2} is generic, so a card with a numeric symbol needs other mana.
/// The five colored units still pay any colored cost.
#[test]
fn colored_symbols_are_paid_and_a_spells_generic_mana_is_not() {
    let mut t = table(&[(JEGANTHA, B), ("Alms Beast", H)]);
    t.assert_cast_refused("Alms Beast");
    t.tap(JEGANTHA);
    t.assert_cast_refused("Alms Beast");

    let mut t = table(&[(JEGANTHA, B), ("Mantis Rider", H)]);
    t.cast("Mantis Rider", &[]);
    assert_eq!(t.pool(), (vec![Black, Green], vec![]));

    let mut t = table(&[(JEGANTHA, B), ("Maelstrom Nexus", H)]);
    t.cast("Maelstrom Nexus", &[]);
    assert_eq!(t.pool(), (vec![], vec![]));
}

/// CR 601.2h: the Forest pays {1} because Jegantha's {G} can only pay {G},
/// whichever mana entered the pool first.
#[test]
fn unrestricted_mana_is_kept_for_the_generic_part() {
    for jegantha_first in [true, false] {
        let mut t = table(&[(JEGANTHA, B), ("Rampant Growth", H)]);
        if jegantha_first {
            t.tap(JEGANTHA);
            t.float("Forest", 1);
        } else {
            t.float("Forest", 1);
            t.tap(JEGANTHA);
        }
        t.cast("Rampant Growth", &[]);
        assert_eq!(t.pool(), (vec![White, Blue, Black, Red], vec![]));
    }

    let mut t = table(&[(JEGANTHA, B), ("Forest", B), ("Rampant Growth", H)]);
    t.cast("Rampant Growth", &[]);
    assert!(t.tapped("Forest"));
    assert_eq!(t.pool(), (vec![White, Blue, Black, Red], vec![]));
}

/// CR 107.4e: {2/W} is paid with {W} or with two generic mana, and only the
/// first is open to this mana.
#[test]
fn two_generic_hybrid_symbols_take_only_their_colored_half() {
    let mut t = table(&[(JEGANTHA, B), ("Spectral Procession", H)]);
    t.tap(JEGANTHA);
    t.float("Plains", 1);
    t.assert_cast_refused("Spectral Procession");

    t.float("Plains", 1);
    t.cast("Spectral Procession", &[]);
    assert_eq!(t.pool(), (vec![Blue, Black, Red, Green], vec![]));
}

/// CR 107.3 + CR 107.4b: {X} is generic mana.
#[test]
fn x_is_generic_mana() {
    let mut t = table(&[(JEGANTHA, B), ("Blaze", H)]);
    assert_eq!(t.max_x("Blaze"), 0);

    let mut t = table(&[
        (JEGANTHA, B),
        ("Mountain", B),
        ("Mountain", B),
        ("Blaze", H),
    ]);
    assert_eq!(t.max_x("Blaze"), 2);
    t.act(GameAction::ChooseX { value: 2 });
    t.announce(None, &[TargetRef::Player(P1)]).unwrap();
    t.assert_cast("Blaze");
    assert_eq!(t.pool(), (vec![White, Blue, Black, Green], vec![]));
    t.resolve_stack();
    assert_eq!(t.r.state().players[1].life, 18);
}

/// CR 602.2b: an activation cost is paid by the same rules as a spell's.
#[test]
fn activation_costs_follow_the_same_split() {
    let mut t = table(&[(JEGANTHA, B), ("Walking Ballista", B), ("Shivan Dragon", B)]);
    let ballista = t.ability("Walking Ballista", "{4}");
    let dragon = t.ability("Shivan Dragon", "{R}");
    t.tap(JEGANTHA);
    t.assert_activation_refused("Walking Ballista", ballista, &[]);
    assert!(t.can_activate("Shivan Dragon", dragon));
    t.try_activate("Shivan Dragon", dragon, &[]).unwrap();
    assert_eq!(t.pool(), (vec![White, Blue, Black, Green], vec![]));
}

/// CR 107.4h + CR 106.6: {S} takes mana from a snow source, and its rulings
/// call it a generic mana symbol, so a snow Jegantha doesn't pay it either.
#[test]
fn snow_symbols_are_generic_mana() {
    for (land, pays) in [("Mountain", false), ("Snow-Covered Mountain", true)] {
        let mut t = table(&[
            (JEGANTHA, B),
            ("Rimefeather Owl", B),
            ("Mountain", B),
            (land, B),
        ]);
        let jegantha = t.id(JEGANTHA);
        t.r.state_mut()
            .objects
            .get_mut(&jegantha)
            .unwrap()
            .counters_mut(Reader::Outside)
            .insert(parse_counter_type("ice"), 1);
        t.r.state_mut().layers_dirty.mark_full();
        engine::game::layers::flush_layers(t.r.state_mut());
        t.tap(JEGANTHA);
        assert!(
            t.units(P0)
                .iter()
                .all(|u| u.supertype == Some(ManaSupertype::Snow)),
            "snow source"
        );
        let owl = t.ability("Rimefeather Owl", "{1}{S}");
        if pays {
            assert!(t.can_activate("Rimefeather Owl", owl));
            t.try_activate("Rimefeather Owl", owl, &[jegantha]).unwrap();
            assert_eq!(t.pool().0.len(), 5);
            assert!((0..2).all(|n| {
                let land = if n == 0 { "Mountain" } else { land };
                t.tapped(land)
            }));
        } else {
            t.assert_activation_refused("Rimefeather Owl", owl, &[jegantha]);
        }
    }
}

/// CR 118.12a: "unless its controller pays {3}" asks for generic mana during
/// resolution, outside any cast or activation.
#[test]
fn resolution_payments_follow_the_same_split() {
    for mountains in [0, 3] {
        let mut t = table_for(
            Phase::PreCombatMain,
            &[
                (P0, JEGANTHA, B),
                (P0, "Rampant Growth", H),
                (P1, "Mana Leak", H),
            ],
        );
        t.float("Forest", 2);
        t.cast("Rampant Growth", &[]);
        t.float_for(P1, "Island", 2);
        t.act(GameAction::PassPriority);
        let growth = t.id("Rampant Growth");
        let leak = [TargetRef::Object(growth)];
        t.try_cast("Mana Leak", CastPaymentMode::Auto, None, &leak)
            .unwrap();
        t.assert_cast("Mana Leak");
        t.act(GameAction::PassPriority);
        t.act(GameAction::PassPriority);
        assert!(matches!(
            t.r.state().waiting_for,
            WaitingFor::UnlessPayment { player: P0, .. }
        ));
        t.tap(JEGANTHA);
        t.float("Mountain", mountains);
        let paid = t.try_act(GameAction::PayUnlessCost { pay: true });
        assert_eq!(t.pool().0.len(), 5, "Jegantha's mana pays none of {{3}}");
        if mountains == 0 {
            if paid.is_err() {
                t.act(GameAction::PayUnlessCost { pay: false });
            }
            assert_eq!(t.zone("Rampant Growth"), Zone::Graveyard);
            assert!(t.r.state().stack.is_empty());
        } else {
            paid.unwrap();
            assert!(t.pool().1.is_empty());
            assert_eq!(t.zone("Rampant Growth"), Zone::Stack);
        }
    }
}

/// CR 116.2g + CR 702.139a: putting a companion into hand costs {3}.
#[test]
fn special_actions_follow_the_same_split() {
    let mut t = table(&[(JEGANTHA, B)]);
    let face = shared_card_db()
        .unwrap()
        .get_face_by_name("Lurrus of the Dream-Den")
        .unwrap()
        .clone();
    t.r.state_mut().players[0].companion = Some(CompanionInfo {
        card: DeckEntry {
            card: face,
            count: 1,
        },
        used: false,
        printing: DisplayOnly::default(),
    });
    assert!(!can_activate_companion(t.r.state(), P0));
    t.tap(JEGANTHA);
    assert!(!can_activate_companion(t.r.state(), P0));
    assert!(t.try_act(GameAction::CompanionToHand).is_err());
    assert_eq!(t.pool().0.len(), 5);

    t.float("Mountain", 3);
    assert!(can_activate_companion(t.r.state(), P0));
    t.act(GameAction::CompanionToHand);
    assert_eq!(t.pool(), (vec![White, Blue, Black, Red, Green], vec![]));
}

/// CR 118.3a: a player picks which mana to spend, but only for a symbol that
/// mana can pay.
#[test]
fn pins_accept_only_symbols_the_mana_can_pay() {
    let mut t = table(&[(JEGANTHA, B), ("Alms Beast", H)]);
    t.tap(JEGANTHA);
    t.float("Mountain", 2);
    t.cast_manual("Alms Beast", &[]);
    let blue = t.pip(Blue, true);
    assert!(t
        .try_act(GameAction::SpendPoolMana { pip_id: blue })
        .is_err());
    t.pin(White, true);
    t.act(GameAction::PassPriority);
    t.assert_cast("Alms Beast");
    assert_eq!(t.pool(), (vec![Blue, Red, Green], vec![]));

    // The pinned Forest pays {1}; Jegantha's {G} pays {G}.
    let mut t = table(&[(JEGANTHA, B), ("Rampant Growth", H)]);
    t.tap(JEGANTHA);
    t.float("Forest", 1);
    t.cast_manual("Rampant Growth", &[]);
    t.pin(Green, false);
    t.act(GameAction::PassPriority);
    t.assert_cast("Rampant Growth");
    assert_eq!(t.pool(), (vec![White, Blue, Black, Red], vec![]));
}

/// CR 609.4b: spending mana as though it were any color changes which colored
/// symbols it pays. It doesn't lift a restriction on the mana.
#[test]
fn any_color_permission_does_not_open_generic_costs() {
    let mut t = table(&[(JEGANTHA, B), ("Chromatic Orrery", B), ("Alms Beast", H)]);
    let orrery = t.id("Chromatic Orrery");
    t.r.state_mut().objects.get_mut(&orrery).unwrap().tapped = true;
    t.assert_cast_refused("Alms Beast");

    let mut t = table(&[
        ("Plains", B),
        (JEGANTHA, B),
        ("Plains", B),
        ("Plains", B),
        ("Plains", B),
        ("Chromatic Orrery", B),
        ("Shivan Dragon", H),
    ]);
    let orrery = t.id("Chromatic Orrery");
    t.r.state_mut().objects.get_mut(&orrery).unwrap().tapped = true;
    t.cast("Shivan Dragon", &[]);
    let (typed, free) = t.pool();
    assert_eq!((typed.len(), free.len()), (3, 0));
}

/// CR 107.4f: with the Swamp needed for {1}, only Jegantha's {B} is left for a
/// Phyrexian symbol, and life pays the other.
#[test]
fn phyrexian_symbols_leave_unrestricted_mana_for_the_generic_part() {
    let mut t = table(&[(JEGANTHA, B), ("Shivan Dragon", B), ("Dismember", H)]);
    t.tap(JEGANTHA);
    t.float("Swamp", 1);
    let dragon = TargetRef::Object(t.id("Shivan Dragon"));
    assert!(t.can_cast("Dismember"));
    t.try_cast("Dismember", CastPaymentMode::Auto, None, &[dragon])
        .unwrap();
    assert!(
        matches!(&t.r.state().waiting_for, WaitingFor::PhyrexianPayment { shards, .. } if shards.len() == 2),
        "{:?}",
        t.r.state().waiting_for
    );
    t.act(GameAction::SubmitPhyrexianChoices {
        choices: vec![ShardChoice::PayMana, ShardChoice::PayLife],
    });
    t.assert_cast("Dismember");
    assert_eq!(t.pool(), (vec![White, Blue, Red, Green], vec![]));
    assert_eq!(t.r.state().players[0].life, 18);
}

/// CR 601.2g: automatic payment counts a source's leftover mana toward generic
/// costs only when that mana can pay them.
#[test]
fn automatic_payment_counts_only_mana_that_can_pay_generic() {
    let mut t = table(&[(JEGANTHA, B), (INTELLIGENCE, B), ("Shivan Dragon", H)]);
    t.assert_cast_refused("Shivan Dragon");

    for sources in [[JEGANTHA, "Timeless Lotus"], ["Timeless Lotus", JEGANTHA]] {
        let mut t = table(&[(sources[0], B), (sources[1], B), ("Shivan Dragon", H)]);
        t.cast("Shivan Dragon", &[]);
        assert_eq!(t.pool(), (vec![White, Blue, Black, Green], vec![]));
    }
}

/// CR 605.3a: a mana ability's own mana cost is a cost like any other.
#[test]
fn mana_ability_sub_costs_follow_the_same_split() {
    let mut t = table(&[(JEGANTHA, B), ("Prophetic Prism", B)]);
    let prism = t.ability("Prophetic Prism", "{1}");
    t.tap(JEGANTHA);
    t.assert_activation_refused("Prophetic Prism", prism, &[]);

    t.float("Mountain", 1);
    assert!(t.can_activate("Prophetic Prism", prism));
    t.try_activate("Prophetic Prism", prism, &[]).unwrap();
    assert!(t.tapped("Prophetic Prism"));
    assert_eq!(t.pool().0.len(), 5);
}

/// Horizon Stone ruling (2020-11-10): restrictions stay with unspent mana when
/// it becomes colorless (CR 106.6).
#[test]
fn recolored_mana_keeps_the_restriction() {
    let mut t = table_for(
        Phase::Upkeep,
        &[
            (P0, JEGANTHA, B),
            (P0, "Horizon Stone", B),
            (P0, "Walking Ballista", B),
            (P0, "Thought-Knot Seer", H),
        ],
    );
    t.tap(JEGANTHA);
    t.r.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(t.r.state().phase, Phase::PreCombatMain);
    assert_eq!(t.r.state().waiting_for, WaitingFor::Priority { player: P0 });
    assert_eq!(t.pool(), (vec![Colorless; 5], vec![]));
    let ballista = t.ability("Walking Ballista", "{4}");
    t.assert_activation_refused("Walking Ballista", ballista, &[]);

    t.float("Mountain", 3);
    t.cast("Thought-Knot Seer", &[]);
    assert_eq!(t.pool(), (vec![Colorless; 4], vec![]));
}

/// CR 107.3a + CR 702.51a / CR 702.126a: the {X} maximum counts what each
/// source can really add, beside permanents that can also be tapped for the cost.
#[test]
fn x_maximum_with_convoke_and_improvise() {
    let mut t = table(&[
        (JEGANTHA, B),
        ("Forest", B),
        ("Forest", B),
        ("Forest", B),
        ("Forest", B),
        ("Chord of Calling", H),
    ]);
    assert_eq!(t.max_x("Chord of Calling"), 2);

    let mut t = table(&[
        ("Inspiring Statuary", B),
        (JEGANTHA, B),
        (INTELLIGENCE, B),
        ("Villainous Wealth", H),
    ]);
    assert_eq!(t.max_x("Villainous Wealth"), 2);
    t.act(GameAction::ChooseX { value: 2 });
    t.announce(None, &[TargetRef::Player(P1)]).unwrap();
    assert!(
        matches!(t.r.state().waiting_for, WaitingFor::ManaPayment { .. }),
        "{:?}",
        t.r.state().waiting_for
    );
    t.tap(JEGANTHA);
    for artifact in ["Inspiring Statuary", INTELLIGENCE] {
        t.act(GameAction::TapForConvoke {
            object_id: t.id(artifact),
            mana_type: Colorless,
        });
    }
    t.act(GameAction::PassPriority);
    t.assert_cast("Villainous Wealth");
    assert_eq!(t.pool(), (vec![White, Red], vec![]));
}

/// CR 609.4b: under an any-color permission two of Jegantha's units pay {R}{R}
/// and the Mountains pay {X}{X}{X}.
#[test]
fn x_maximum_under_an_any_color_permission() {
    let mut t = table(&[
        ("Chromatic Orrery", B),
        (JEGANTHA, B),
        ("Mountain", B),
        ("Mountain", B),
        ("Mountain", B),
        ("Crackle with Power", H),
    ]);
    let orrery = t.id("Chromatic Orrery");
    t.r.state_mut().objects.get_mut(&orrery).unwrap().tapped = true;
    assert_eq!(t.max_x("Crackle with Power"), 1);
    t.act(GameAction::ChooseX { value: 1 });
    t.announce(None, &[TargetRef::Player(P1)]).unwrap();
    t.assert_cast("Crackle with Power");
    t.resolve_stack();
    assert_eq!(t.r.state().players[1].life, 15);
}

/// Quicksilver Elemental beside Jegantha, having gained `donor`'s abilities for
/// `islands` blue mana. Returns the index of the gained `cost` ability.
fn quicksilver_with(
    donor: &'static str,
    cost: &str,
    islands: usize,
    others: &[(PlayerId, &'static str, Zone)],
) -> (Table, usize) {
    let mut cards = vec![
        (P0, JEGANTHA, B),
        (P0, "Quicksilver Elemental", B),
        (P0, donor, B),
    ];
    cards.extend_from_slice(others);
    let mut t = table_for(Phase::BeginCombat, &cards);
    t.float("Island", islands);
    let copy = t.ability("Quicksilver Elemental", "{U}");
    let donor = t.id(donor);
    t.try_activate("Quicksilver Elemental", copy, &[donor])
        .unwrap();
    t.resolve_stack();
    assert_eq!(t.r.state().phase, Phase::BeginCombat);
    assert_eq!(t.pool(), (vec![], vec![]));
    let index = t.ability("Quicksilver Elemental", cost);
    (t, index)
}

/// CR 609.4b: Quicksilver Elemental lets blue mana alone pay any color, so
/// which unit pays which symbol decides whether the cost can be paid.
#[test]
fn a_blue_only_permission_is_searched_for_a_complete_payment() {
    let acquire = |donor, cost| quicksilver_with(donor, cost, 1, &[]);

    let (mut t, index) = acquire("Heron of Hope", "{1}{W}");
    t.tap(JEGANTHA);
    t.keep_typed(&[Blue, Black]);
    t.assert_activation_refused("Quicksilver Elemental", index, &[]);

    let (mut t, index) = acquire("Heron of Hope", "{1}{W}");
    t.tap(JEGANTHA);
    t.keep_typed(&[Blue]);
    t.float("Plains", 1);
    assert!(t.can_activate("Quicksilver Elemental", index));
    t.try_activate("Quicksilver Elemental", index, &[]).unwrap();
    assert_eq!(t.pool(), (vec![], vec![]));

    let (mut t, index) = acquire("Najeela, the Blade-Blossom", "{W}{U}{B}{R}{G}");
    t.tap(JEGANTHA);
    t.keep_typed(&[Blue, Black, Red, Green]);
    t.float("Plains", 1);
    assert!(t.can_activate("Quicksilver Elemental", index));
    t.try_activate("Quicksilver Elemental", index, &[]).unwrap();
    assert_eq!(t.pool(), (vec![], vec![]));
}

/// Activate Quicksilver Elemental's gained ability, answering its Phyrexian
/// prompt with `choices` and its discard with `discard`, up to the stack.
fn pay_gained_ability(
    t: &mut Table,
    index: usize,
    choices: &[ShardChoice],
    discard: &[&str],
) -> Result<(), String> {
    t.try_activate("Quicksilver Elemental", index, &[])?;
    let mut prompted = false;
    for _ in 0..4 {
        let action = match &t.r.state().waiting_for {
            WaitingFor::Priority { .. } => {
                assert!(prompted, "the Phyrexian prompt must be reached");
                assert_eq!(t.r.state().stack.len(), 1);
                return Ok(());
            }
            WaitingFor::PhyrexianPayment { shards, .. } => {
                assert_eq!(shards.len(), choices.len());
                prompted = true;
                GameAction::SubmitPhyrexianChoices {
                    choices: choices.to_vec(),
                }
            }
            _ => GameAction::SelectCards {
                cards: discard.iter().map(|name| t.id(name)).collect(),
            },
        };
        t.try_act(action)?;
    }
    panic!("payment did not finish: {:?}", t.r.state().waiting_for)
}

/// CR 107.4f + CR 609.4b + CR 106.6: a Phyrexian symbol paid with mana is
/// matched with the rest of the cost, so Jegantha's {U} pays one {R/P} of Solphim's {1}{R/P}{R/P} and
/// a Mountain's {R} is left for {1}.
#[test]
fn phyrexian_symbols_paid_with_mana_share_the_search() {
    use ShardChoice::{PayLife, PayMana};
    const HAND: [(PlayerId, &str, Zone); 2] = [(P0, "Wastes", H), (P0, "Forest", H)];
    for (choices, life, left) in [
        ([PayMana, PayMana], 20, vec![]),
        ([PayMana, PayLife], 18, vec![Blue]),
    ] {
        let (mut t, index) = quicksilver_with("Solphim, Mayhem Dominus", "{1}{R/P}{R/P}", 1, &HAND);
        t.tap(JEGANTHA);
        t.keep_typed(&[Blue]);
        t.float("Mountain", 2);
        assert!(t.can_activate("Quicksilver Elemental", index));
        pay_gained_ability(&mut t, index, &choices, &["Wastes", "Forest"])
            .unwrap_or_else(|e| panic!("{choices:?}: {e}"));
        assert_eq!(t.r.state().players[0].life, life, "{choices:?}");
        assert_eq!(t.pool(), (left, vec![]), "{choices:?}");
    }
}

/// CR 601.2g: the same floating mana covers Solphim's cost, so automatic payment
/// has no reason to tap a land for {1}.
#[test]
fn automatic_payment_sees_that_phyrexian_symbols_are_covered() {
    use ShardChoice::PayMana;
    let (mut t, index) = quicksilver_with(
        "Solphim, Mayhem Dominus",
        "{1}{R/P}{R/P}",
        1,
        &[(P0, "Wastes", H), (P0, "Forest", H), (P0, "Swamp", B)],
    );
    t.tap(JEGANTHA);
    t.keep_typed(&[Blue]);
    t.float("Mountain", 2);
    pay_gained_ability(&mut t, index, &[PayMana, PayMana], &["Wastes", "Forest"]).unwrap();
    assert_eq!(t.r.state().players[0].life, 20);
    assert_eq!(t.pool(), (vec![], vec![]));
    assert!(!t.tapped("Swamp"));
}

/// CR 107.4e + CR 601.2g: Jegantha's {W} and {G} pay Heartmender's hybrids and
/// the Forest's {G} pays {1}, so automatic payment taps one land for the other
/// {1}. Spending both {G} on the hybrids would strand the {W} and tap two.
#[test]
fn automatic_payment_leaves_the_least_to_tap_lands_for() {
    const LANDS: [&str; 5] = ["Mountain", "Swamp", "Mountain", "Island", "Plains"];
    for restricted in [true, false] {
        let mut cards = vec![(JEGANTHA, B), ("Heartmender", H)];
        cards.extend(LANDS.map(|land| (land, B)));
        let mut t = table(&cards);
        if restricted {
            t.tap(JEGANTHA);
        } else {
            for land in ["Plains", "Island", "Swamp", "Mountain", "Forest"] {
                t.float(land, 1);
            }
        }
        t.float("Forest", 1);
        t.cast("Heartmender", &[]);
        if restricted {
            assert_eq!(t.tapped_of(&LANDS), 1);
            assert_eq!(t.pool(), (vec![Blue, Black, Red], vec![]));
        } else {
            // All six units can pay {2}, so no land is needed.
            assert_eq!(t.tapped_of(&LANDS), 0);
            assert_eq!(t.pool().1.len(), 2);
        }
    }
}

/// CR 601.2g + CR 609.4b: with Suppression Field's {2} added, the floating mana
/// covers all but {2} of each gained ability, whether or not its {U} is barred
/// from generic costs.
#[test]
fn automatic_payment_spends_restricted_substitutes_before_tapping() {
    const SWAMPS: [(PlayerId, &str, Zone); 3] = [(P0, "Swamp", B); 3];
    let pay = |donor, cost, float: &'static str, count, choices: &[ShardChoice]| {
        for restricted in [true, false] {
            let mut others = vec![
                (P0, "Suppression Field", B),
                (P0, "Wastes", H),
                (P0, "Forest", H),
            ];
            others.extend(SWAMPS);
            let (mut t, index) = quicksilver_with(donor, cost, 3, &others);
            if restricted {
                t.tap(JEGANTHA);
                t.keep_typed(&[Blue]);
            } else {
                t.float("Island", 1);
            }
            t.float(float, count);
            if choices.is_empty() {
                t.try_activate("Quicksilver Elemental", index, &[]).unwrap();
            } else {
                pay_gained_ability(&mut t, index, choices, &["Wastes", "Forest"]).unwrap();
            }
            assert_eq!(t.r.state().stack.len(), 1, "{donor}");
            assert_eq!(t.r.state().players[0].life, 20, "{donor}");
            assert_eq!(t.pool(), (vec![], vec![]), "{donor} {restricted}");
            assert_eq!(t.tapped_of(&["Swamp"; 3]), 2, "{donor} {restricted}");
        }
    };
    pay("Heron of Hope", "{1}{W}", "Plains", 1, &[]);
    pay(
        "Solphim, Mayhem Dominus",
        "{1}{R/P}{R/P}",
        "Mountain",
        2,
        &[ShardChoice::PayMana; 2],
    );
}

/// CR 107.4e + CR 609.4b: two {U} pay two of Tazri's {2/C} symbols, {R} and {G}
/// pay their own, and {W}{B} pay Suppression Field's {2}. Automatic payment must
/// see that the pool covers the cost and leave the Wastes alone.
#[test]
fn automatic_payment_sees_that_two_generic_hybrids_are_covered() {
    for restricted in [true, false] {
        let (mut t, index) = quicksilver_with(
            "Tazri, Beacon of Unity",
            "{2/U}{2/B}{2/R}{2/G}",
            3,
            &[
                (P0, INTELLIGENCE, B),
                (P0, "Suppression Field", B),
                (P0, "Wastes", B),
            ],
        );
        if restricted {
            t.tap(JEGANTHA);
            t.tap(INTELLIGENCE);
            t.keep_typed(&[Blue]);
        } else {
            t.float("Island", 2);
        }
        for land in ["Plains", "Swamp", "Mountain", "Forest"] {
            t.float(land, 1);
        }
        t.try_activate("Quicksilver Elemental", index, &[]).unwrap();
        assert_eq!(t.r.state().stack.len(), 1);
        assert_eq!(t.pool(), (vec![], vec![]), "restricted {restricted}");
        assert!(!t.tapped("Wastes"), "restricted {restricted}");
    }
}

/// CR 107.4f + CR 609.4b: K'rrik, Son of Yawgmoth makes the {B} of Vizkopa
/// Guildmage's {1}{W}{B} payable with life. Two restricted {U} pay {W}{B} and
/// the Plains' {W} pays {1}, so paying {B} with mana must be offered.
#[test]
fn a_phyrexian_prompt_offers_mana_whenever_the_payer_accepts_it() {
    use engine::types::game_state::ShardOptions;
    let (mut t, index) = quicksilver_with(
        "Vizkopa Guildmage",
        "{1}{W}{B}",
        1,
        &[(P0, INTELLIGENCE, B), (P0, "K'rrik, Son of Yawgmoth", B)],
    );
    t.tap(JEGANTHA);
    t.tap(INTELLIGENCE);
    t.keep_typed(&[Blue]);
    t.float("Plains", 1);
    let target = t.id("Quicksilver Elemental");
    t.try_activate("Quicksilver Elemental", index, &[target])
        .unwrap();
    let WaitingFor::PhyrexianPayment { shards, .. } = &t.r.state().waiting_for else {
        panic!("{:?}", t.r.state().waiting_for);
    };
    let options: Vec<_> = shards.iter().map(|shard| shard.options).collect();
    assert_eq!(options, [ShardOptions::ManaOrLife]);
    t.act(GameAction::SubmitPhyrexianChoices {
        choices: vec![ShardChoice::PayMana],
    });
    assert_eq!(t.r.state().stack.len(), 1);
    assert_eq!(t.r.state().players[0].life, 20);
    assert_eq!(t.pool(), (vec![], vec![]));
}

/// CR 107.4e + CR 107.4f: K'rrik, Son of Yawgmoth makes the {2/B} of Tazri,
/// Beacon of Unity payable with life. Paid with mana, it takes Jegantha's {U}
/// and leaves the Swamp's {B} for Suppression Field's {2}, with no need for the
/// Wastes.
#[test]
fn a_life_payable_two_generic_hybrid_paid_with_mana_shares_the_search() {
    let (mut t, index) = quicksilver_with(
        "Tazri, Beacon of Unity",
        "{2/U}{2/B}{2/R}{2/G}",
        3,
        &[
            (P0, INTELLIGENCE, B),
            (P0, "K'rrik, Son of Yawgmoth", B),
            (P0, "Suppression Field", B),
            (P0, "Wastes", B),
        ],
    );
    t.tap(JEGANTHA);
    t.tap(INTELLIGENCE);
    t.keep_typed(&[Blue, Red, Green]);
    t.float("Swamp", 1);
    t.float("Plains", 1);
    pay_gained_ability(&mut t, index, &[ShardChoice::PayMana], &[]).unwrap();
    assert_eq!(t.r.state().players[0].life, 20);
    assert_eq!(t.pool(), (vec![Red, Green], vec![]));
    assert!(!t.tapped("Wastes"));
}

/// CR 702.132a: a helper pays only generic mana.
#[test]
fn assist_takes_only_mana_that_can_pay_generic() {
    for mountains in [0, 1] {
        let mut t = table_for(
            Phase::PreCombatMain,
            &[(P0, "Huddle Up", H), (P1, JEGANTHA, B)],
        );
        // P1 activates while holding priority, and P0's window is then restored.
        let window = t.r.state().waiting_for.clone();
        t.r.state_mut().waiting_for = WaitingFor::Priority { player: P1 };
        t.r.state_mut().priority_player = P1;
        t.tap(JEGANTHA);
        t.r.state_mut().waiting_for = window;
        t.r.state_mut().priority_player = P0;
        t.float_for(P1, "Mountain", mountains);
        t.float("Island", 1);
        t.float("Mountain", 2 - mountains);
        t.try_cast(
            "Huddle Up",
            CastPaymentMode::Auto,
            None,
            &[TargetRef::Player(P0), TargetRef::Player(P1)],
        )
        .unwrap();
        if matches!(
            t.r.state().waiting_for,
            WaitingFor::AssistChoosePlayer { .. }
        ) {
            let chosen = t.try_act(GameAction::ChooseAssistPlayer { player: Some(P1) });
            let committed =
                chosen.and_then(|()| t.try_act(GameAction::CommitAssistPayment { generic: 1 }));
            assert_eq!(committed.is_ok(), mountains == 1, "{committed:?}");
        } else {
            assert_eq!(mountains, 0, "a helper with a Mountain must be offered");
        }
        assert_eq!(t.pool_of(P1).0.len(), 5);
        if mountains == 1 {
            if matches!(t.r.state().waiting_for, WaitingFor::ManaPayment { .. }) {
                t.act(GameAction::PassPriority);
            }
            t.assert_cast("Huddle Up");
            assert_eq!(
                t.pool_of(P1),
                (vec![White, Blue, Black, Red, Green], vec![])
            );
            assert_eq!(t.pool(), (vec![], vec![]));
        }
    }
}

/// "Spend only black and/or red mana on X" narrows {X} by color; the black and
/// red mana that can't pay generic costs stays out of it too.
#[test]
fn a_color_restricted_x_still_skips_the_restricted_mana() {
    let mut t = table(&[(JEGANTHA, B), (INTELLIGENCE, B), ("Soul Burn", H)]);
    t.tap(JEGANTHA);
    t.tap(INTELLIGENCE);
    t.float("Mountain", 3);
    let target = [TargetRef::Player(P1)];
    t.try_cast("Soul Burn", CastPaymentMode::Auto, Some(1), &target)
        .unwrap();
    t.assert_cast("Soul Burn");
    assert_eq!(
        t.pool(),
        (
            vec![White, White, Blue, Blue, Black, Red, Red, Green, Green],
            vec![]
        )
    );
}

/// CR 601.2h: the unpaid remainder shown for a pinned selection is the smallest
/// one those units leave, and a selection that covers the cost pays it.
#[test]
fn pinned_selection_previews_and_finalizes() {
    let bullseye = |swamp: bool| {
        let mut t = table(&[(JEGANTHA, B), ("Bullseye, Death Dealer", H)]);
        t.tap(JEGANTHA);
        t.float("Swamp", 2);
        t.cast_manual("Bullseye, Death Dealer", &[]);
        if swamp {
            t.pin(Black, false);
        }
        t.pin(Red, true);
        t.remaining()
    };
    assert_eq!(bullseye(true), Some(ManaCost::generic(1)));
    assert_eq!(bullseye(false), Some(ManaCost::generic(2)));

    let mut t = table(&[(JEGANTHA, B), ("Toluz, Clever Conductor", H)]);
    t.tap(JEGANTHA);
    t.float("Plains", 1);
    t.cast_manual("Toluz, Clever Conductor", &[]);
    t.pin(White, false);
    t.pin(Blue, true);
    t.pin(Black, true);
    assert_eq!(t.remaining(), Some(ManaCost::NoCost));
    t.act(GameAction::PassPriority);
    t.assert_cast("Toluz, Clever Conductor");
    assert_eq!(t.pool(), (vec![White, Red, Green], vec![]));

    let mut t = table(&[(JEGANTHA, B), ("Manamorphose", H)]);
    t.tap(JEGANTHA);
    t.float("Mountain", 1);
    t.cast_manual("Manamorphose", &[]);
    t.pin(Red, false);
    t.pin(Green, true);
    assert_eq!(t.remaining(), Some(ManaCost::NoCost));
    t.act(GameAction::PassPriority);
    t.assert_cast("Manamorphose");
    assert_eq!(t.pool(), (vec![White, Blue, Black, Red], vec![]));
}

/// CR 605.4a: Kinnan's and Badgermole Cub's triggered mana abilities add their
/// own mana, which "this mana" doesn't describe.
#[test]
fn mana_another_ability_adds_is_unrestricted() {
    let mut t = table(&[(JEGANTHA, B), ("Rampant Growth", H)]);
    t.assert_cast_refused("Rampant Growth");

    for other in ["Kinnan, Bonder Prodigy", "Badgermole Cub"] {
        let mut t = table(&[(JEGANTHA, B), (other, B), ("Rampant Growth", H)]);
        t.cast("Rampant Growth", &[]);
        assert!(t.tapped(JEGANTHA));
        assert_eq!(t.pool(), (vec![White, Blue, Black, Red], vec![]), "{other}");
    }
}

/// CR 605.4a: automatic payment plans with the {G} Badgermole Cub adds to a
/// creature's mana, whatever that creature's own mana can pay.
#[test]
fn automatic_payment_plans_with_named_mana_other_abilities_add() {
    let mut t = table(&[
        (JEGANTHA, B),
        ("Badgermole Cub", B),
        ("Forest", B),
        ("Alpine Grizzly", H),
    ]);
    t.cast("Alpine Grizzly", &[]);
    assert_eq!(t.pool(), (vec![White, Blue, Black, Red], vec![]));

    let elves = ["Llanowar Elves", "Llanowar Elves"];
    let mut t = table(&[
        (elves[0], B),
        (elves[1], B),
        ("Badgermole Cub", B),
        ("Rampant Growth", H),
    ]);
    t.cast("Rampant Growth", &[]);
    assert_eq!(t.tapped_of(&elves), 1);
}

/// CR 601.2g: floating mana is held back for the generic part when an untapped
/// source can add the colored part.
#[test]
fn floating_mana_waits_for_the_part_only_it_can_pay() {
    let mut t = table(&[(JEGANTHA, B), (INTELLIGENCE, B), ("Rampant Growth", H)]);
    t.tap(JEGANTHA);
    t.assert_cast_refused("Rampant Growth");
    assert!(!t.tapped(INTELLIGENCE));

    let mut t = table(&[(JEGANTHA, B), ("Rampant Growth", H)]);
    t.float("Forest", 1);
    t.cast("Rampant Growth", &[]);
    assert_eq!(t.pool(), (vec![White, Blue, Black, Red], vec![]));

    let mut t = table(&[(JEGANTHA, B), ("Inzerva, Master of Insights", H)]);
    t.float("Island", 1);
    t.cast("Inzerva, Master of Insights", &[]);
    assert_eq!(t.pool(), (vec![White, Black, Green], vec![]));
}

/// CR 601.2g: one Forest pays {1} and the other pays {G}, so only one {G} is
/// left to a restricted source. Leaving both would tap the second one too.
#[test]
fn only_the_symbols_floating_mana_cannot_cover_wait_for_a_source() {
    let mut t = table(&[(JEGANTHA, B), (INTELLIGENCE, B), ("Trained Armodon", H)]);
    t.float("Forest", 2);
    t.cast("Trained Armodon", &[]);
    assert_eq!(t.tapped_of(&[JEGANTHA, INTELLIGENCE]), 1);
    assert_eq!(t.pool(), (vec![White, Blue, Black, Red], vec![]));
}

/// CR 601.2g + CR 605.3a: the same division when a source has to be activated
/// by hand during the payment.
#[test]
fn manual_sources_and_floating_mana_share_the_cost() {
    let mut t = table(&[(JEGANTHA, B), ("Kozilek's Predator", H)]);
    t.float("Forest", 1);
    t.assert_cast_refused("Kozilek's Predator");

    let mut t = table(&[
        (JEGANTHA, B),
        ("Ashnod's Altar", B),
        ("Grizzly Bears", B),
        ("Kozilek's Predator", H),
    ]);
    t.float("Forest", 1);
    assert!(t.can_cast("Kozilek's Predator"));
    t.cast_manual("Kozilek's Predator", &[]);
    t.tap(JEGANTHA);
    let altar = t.id("Ashnod's Altar");
    t.act(GameAction::ActivateAbility {
        source_id: altar,
        ability_index: t.ability("Ashnod's Altar", "Sacrifice"),
        payment_mode: CastPaymentMode::Auto,
    });
    t.act(GameAction::SelectCards {
        cards: vec![t.id("Grizzly Bears")],
    });
    t.act(GameAction::PassPriority);
    t.assert_cast("Kozilek's Predator");
    assert_eq!(t.pool(), (vec![White, Blue, Black, Red], vec![]));
}

/// CR 106.6 + CR 605.4a: Kinnan's mana isn't Jegantha's, so the offer counts it
/// toward the generic part when another source has to be activated by hand.
#[test]
fn added_mana_pays_generic_costs_beside_a_manual_source() {
    for (altar, color, spell) in [
        ("Phyrexian Altar", Some(Green), "Alpine Grizzly"),
        ("Phyrexian Altar", Some(Green), "Trained Armodon"),
        // Kinnan's {G} pays the second symbol here.
        ("Ashnod's Altar", None, "Trained Armodon"),
    ] {
        let mut t = table(&[
            (JEGANTHA, B),
            ("Kinnan, Bonder Prodigy", B),
            (altar, B),
            ("Grizzly Bears", B),
            (spell, H),
        ]);
        assert!(t.can_cast(spell), "{spell} with {altar}");
        t.cast_manual(spell, &[]);
        t.tap(JEGANTHA);
        t.choose_color(Green);
        t.sacrifice_to(altar, "Grizzly Bears", color);
        t.act(GameAction::PassPriority);
        t.assert_cast(spell);
        assert_eq!(t.pool().0, vec![White, Blue, Black, Red]);
    }

    // One {G} from each of them, and {C} from the altar: {G}{G}{G} isn't payable.
    let mut t = table(&[
        (JEGANTHA, B),
        ("Kinnan, Bonder Prodigy", B),
        ("Ashnod's Altar", B),
        ("Grizzly Bears", B),
        ("Leatherback Baloth", H),
    ]);
    t.assert_cast_refused("Leatherback Baloth");

    // Kinnan's one mana can't pay {2}.
    let mut t = table(&[
        (JEGANTHA, B),
        ("Kinnan, Bonder Prodigy", B),
        ("Alpine Grizzly", H),
    ]);
    t.assert_cast_refused("Alpine Grizzly");
}

/// CR 107.3 + CR 605.4a: mana another ability adds pays for {X}, whether or not
/// the source it rides on is needed for the symbols.
#[test]
fn added_mana_pays_for_x() {
    for (others, max) in [
        (&["Kinnan, Bonder Prodigy"][..], 1),
        (&["Badgermole Cub"], 1),
        (&["Kinnan, Bonder Prodigy", "Badgermole Cub"], 2),
        (&["Kinnan, Bonder Prodigy", INTELLIGENCE], 2),
        // CR 106.6a: more of Jegantha's own mana keeps the restriction.
        (&["Mana Reflection"], 0),
        (&["Nyxbloom Ancient"], 0),
        // CR 106.12a: "Whenever you tap a permanent for {C}", which Jegantha doesn't make.
        (&["Forsaken Monument"], 0),
    ] {
        let board = || {
            let mut cards = vec![(JEGANTHA, B), ("Blaze", H)];
            cards.extend(others.iter().map(|&card| (card, B)));
            table(&cards)
        };
        let mut t = board();
        assert_eq!(t.max_x("Blaze"), max, "{others:?}");
        assert!(t.try_act(GameAction::ChooseX { value: max + 1 }).is_err());
        t.act(GameAction::ChooseX { value: max });
        t.announce(None, &[TargetRef::Player(P1)]).unwrap();
        t.assert_cast("Blaze");
        t.resolve_stack();
        assert_eq!(t.r.state().players[1].life, 20 - max as i32, "{others:?}");
    }

    // CR 608.2d: as an Island, Jegantha lets its controller add {U} from Snowfall.
    // That is a "may", so only Ashaya, which is a land here, is counted.
    let mut t = table(&[
        (JEGANTHA, B),
        ("Ashaya, Soul of the Wild", B),
        ("Prismatic Omen", B),
        ("Snowfall", B),
        ("Blaze", H),
    ]);
    assert_eq!(t.max_x("Blaze"), 1);
}

/// CR 901.7: a face-up plane's triggered abilities work from the command zone, so
/// the mana one adds to Jegantha's tap (CR 605.4a) pays generic costs there. A
/// commander's don't (CR 113.6): Kinnan adds nothing until he is on the battlefield.
#[test]
fn mana_a_plane_adds_pays_generic_costs() {
    let board = |other, spell| table(&[(JEGANTHA, B), (other, Zone::Command), (spell, H)]);
    for plane in ["Eloren Wilds", "Jace's Zendikar"] {
        let mut t = board(plane, "Sol Ring");
        assert_eq!(t.zone(plane), Zone::Command);
        t.cast("Sol Ring", &[]);
        assert!(t.tapped(JEGANTHA), "{plane}");
        assert_eq!(board(plane, "Blaze").max_x("Blaze"), 1, "{plane}");
    }

    const KINNAN: &str = "Kinnan, Bonder Prodigy";
    let mut t = board(KINNAN, "Sol Ring");
    assert_eq!(t.zone(KINNAN), Zone::Command);
    t.assert_cast_refused("Sol Ring");
    assert_eq!(board(KINNAN, "Blaze").max_x("Blaze"), 0);
}

/// CR 106.12a: "Whenever you tap a permanent for {C}, add an additional {C}" adds
/// to a tap that makes {C}, and to no other.
#[test]
fn a_bonus_for_colorless_mana_needs_a_tap_that_makes_it() {
    // What each way to tap the land is said to add, which is what it then adds.
    let lands: [(&str, &[&[ManaType]]); 3] = [
        ("Mountain", &[&[Red]]),
        ("Wastes", &[&[Colorless, Colorless]]),
        // The bonus goes with the {C} ability and not with the other.
        (
            "Adarkar Wastes",
            &[&[Colorless, Colorless], &[White], &[Blue]],
        ),
    ];
    for (land, outputs) in lands {
        let board = || table(&[(land, B), ("Forsaken Monument", B)]);
        let added: Vec<_> = activatable_mana_actions_for_player(board().r.state(), P0)
            .into_iter()
            .map(|action| {
                let mut t = board();
                let offered: Vec<_> = produced_mana_for_action(t.r.state(), &action)
                    .expect("a mana preview")
                    .iter()
                    .map(|unit| unit.mana_type)
                    .collect();
                t.act(action);
                assert_eq!(t.pool(), (vec![], offered.clone()), "{land}");
                offered
            })
            .collect();
        assert_eq!(added, outputs, "{land}");
    }

    // {C}{C}{C} pays {2}{C}, and Jegantha's own mana is no part of {3}{C}.
    let board = |spell| {
        table(&[
            (JEGANTHA, B),
            ("Sol Ring", B),
            ("Forsaken Monument", B),
            (spell, H),
        ])
    };
    board("Matter Reshaper").cast("Matter Reshaper", &[]);
    board("Thought-Knot Seer").assert_cast_refused("Thought-Knot Seer");
}

/// CR 106.6 + CR 107.5: as a Forest, Jegantha adds {G} that can pay generic costs,
/// and each of the three creatures adds one more, so {6} is payable.
#[test]
fn automatic_payment_picks_the_ability_that_adds_more_generic_mana() {
    let board = |spell| {
        table(&[
            (JEGANTHA, B),
            ("Ashaya, Soul of the Wild", B),
            ("Badgermole Cub", B),
            (spell, H),
        ])
    };
    let mut t = board("Dreamstone Hedron");
    t.cast("Dreamstone Hedron", &[]);
    assert_eq!(t.pool(), (vec![], vec![]));
    board("Darksteel Gargoyle").assert_cast_refused("Darksteel Gargoyle");
}

/// CR 106.6a: a replacement effect that makes a source produce more of its mana
/// produces mana with the same restriction.
#[test]
fn multiplied_mana_keeps_the_restriction() {
    let mut t = table(&[(JEGANTHA, B), ("Mana Reflection", B)]);
    t.act(GameAction::ActivateAbility {
        source_id: t.id(JEGANTHA),
        ability_index: t.ability(JEGANTHA, "{T}"),
        payment_mode: CastPaymentMode::Auto,
    });
    let (typed, free) = t.pool();
    assert_eq!((typed.len(), free.len()), (10, 0));
}

/// CR 118.3a + CR 601.2h: a pinned unit that a complete payment can use is used,
/// whatever its half of a hybrid symbol and whatever else is pinned.
#[test]
fn pinned_units_are_spent_when_a_complete_payment_uses_them() {
    const THRESHER: &str = "Arsenal Thresher";
    /// The spell, the lands whose mana floats beside Jegantha's, the pinned units
    /// (color, and whether barred from generic costs), and what is left of Jegantha's.
    type Row = (
        &'static str,
        &'static [&'static str],
        &'static [(ManaType, bool)],
        &'static [ManaType],
    );
    let rows: [Row; 6] = [
        (
            "Manamorphose",
            &["Mountain"],
            &[(Green, true)],
            &[White, Blue, Black, Red],
        ),
        (
            THRESHER,
            &["Island", "Mountain"],
            &[(Black, true)],
            &[White, Red, Green],
        ),
        (
            THRESHER,
            &["Island", "Mountain"],
            &[(Blue, false), (Black, true)],
            &[White, Red, Green],
        ),
        (
            "Indoraptor, the Perfect Hybrid",
            &["Mountain"],
            &[(Red, false), (Green, true)],
            &[White, Blue, Black],
        ),
        (
            "Thopter Foundry",
            &[],
            &[(Black, true)],
            &[White, Red, Green],
        ),
        // Both pins are {G}, and only one of them can pay {1}.
        (
            "Manamorphose",
            &["Forest"],
            &[(Green, false), (Green, true)],
            &[White, Blue, Black, Red],
        ),
    ];
    for (spell, lands, pins, left) in rows {
        let mut t = table(&[(JEGANTHA, B), (spell, H)]);
        t.tap(JEGANTHA);
        for &land in lands {
            t.float(land, 1);
        }
        t.cast_manual(spell, &[]);
        for &(color, typed_only) in pins {
            t.pin(color, typed_only);
        }
        t.act(GameAction::PassPriority);
        t.assert_cast(spell);
        assert_eq!(t.pool(), (left.to_vec(), vec![]), "{spell} with {pins:?}");
    }

    // {W} and {U} compete for {1}, so one of them is given up, but not {G}.
    let mut t = table(&[(JEGANTHA, B), ("Manamorphose", H)]);
    t.tap(JEGANTHA);
    t.float("Plains", 1);
    t.float("Island", 1);
    t.cast_manual("Manamorphose", &[]);
    t.pin(White, false);
    t.pin(Blue, false);
    t.pin(Green, true);
    t.act(GameAction::PassPriority);
    t.assert_cast("Manamorphose");
    let (typed, free) = t.pool();
    assert_eq!((typed, free.len()), (vec![White, Blue, Black, Red], 1));
}

/// CR 118.3a + CR 609.4b: the same under "as though it were mana of any color".
#[test]
fn pinned_units_are_spent_under_an_any_color_permission() {
    let mut t = table(&[(JEGANTHA, B), ("Chromatic Orrery", B), ("Manamorphose", H)]);
    let orrery = t.id("Chromatic Orrery");
    t.r.state_mut().objects.get_mut(&orrery).unwrap().tapped = true;
    t.tap(JEGANTHA);
    t.float("Forest", 1);
    t.cast_manual("Manamorphose", &[]);
    t.pin(Green, false);
    t.pin(Blue, true);
    t.act(GameAction::PassPriority);
    t.assert_cast("Manamorphose");
    assert_eq!(t.pool(), (vec![White, Black, Red, Green], vec![]));
}

/// CR 118.3a: unrestricted mana follows the same rule, and pins that can't all be
/// spent never cost the ones that can.
#[test]
fn unrestricted_pins_follow_the_same_rule() {
    let mut t = table(&[("Timeless Lotus", B), ("Thopter Foundry", H)]);
    t.act(GameAction::ActivateAbility {
        source_id: t.id("Timeless Lotus"),
        ability_index: t.ability("Timeless Lotus", "{T}"),
        payment_mode: CastPaymentMode::Auto,
    });
    t.cast_manual("Thopter Foundry", &[]);
    t.pin(Black, false);
    t.act(GameAction::PassPriority);
    t.assert_cast("Thopter Foundry");
    assert_eq!(t.pool(), (vec![], vec![White, Red, Green]));
}

/// Sowing Mycospawn ({3}{G}, "Kicker {1}{C}") with Chromatic Orrery, after `source`'s
/// mana outlived its upkeep through Horizon Stone and paid for Mantis Rider and
/// Llanowar Elves. One colorless unit is left beside `forests` untapped Forests.
fn mycospawn(source: &'static str, forests: usize) -> Table {
    let mut cards = vec![
        (P0, source, B),
        (P0, "Horizon Stone", B),
        (P0, "Chromatic Orrery", B),
        (P0, "Mantis Rider", H),
        (P0, "Llanowar Elves", H),
        (P0, "Sowing Mycospawn", H),
    ];
    cards.extend(std::iter::repeat_n((P0, "Forest", B), forests));
    let mut t = table_for(Phase::Upkeep, &cards);
    let orrery = t.id("Chromatic Orrery");
    t.r.state_mut().objects.get_mut(&orrery).unwrap().tapped = true;
    t.act(GameAction::ActivateAbility {
        source_id: t.id(source),
        ability_index: t.ability(source, "{T}"),
        payment_mode: CastPaymentMode::Auto,
    });
    t.r.advance_to_phase(Phase::PreCombatMain);
    for spell in ["Mantis Rider", "Llanowar Elves"] {
        t.cast(spell, &[]);
        t.resolve_stack();
    }
    let left = t.units(P0);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].color, Colorless);
    assert_eq!(left[0].restrictions.is_empty(), source != JEGANTHA);
    t
}

/// CR 107.4c + CR 609.4b + CR 601.2h: any mana pays {G} under Chromatic Orrery, but
/// only colorless mana pays {C}, so the one colorless unit has to be kept for the
/// kicker. It is offered and paid whether the {G} floats or is still to be tapped for,
/// and whether or not the colorless unit is barred from generic costs.
#[test]
fn the_only_colorless_mana_is_kept_for_the_colorless_symbol() {
    for source in [JEGANTHA, "Timeless Lotus"] {
        for (mode, tapped_first) in [
            (CastPaymentMode::Auto, false),
            (CastPaymentMode::Auto, true),
            (CastPaymentMode::Manual, true),
        ] {
            if source != JEGANTHA && !tapped_first {
                // Automatic payment doesn't look for this division of unrestricted mana.
                continue;
            }
            let mut t = mycospawn(source, 5);
            if tapped_first {
                t.tap_forests(5);
            }
            let board = format!("{source}, {mode:?}, floating {tapped_first}");
            t.try_cast("Sowing Mycospawn", mode, None, &[]).unwrap();
            assert!(
                matches!(
                    t.r.state().waiting_for,
                    WaitingFor::OptionalCostChoice { .. }
                ),
                "{board}: the kicker must be offered, got {:?}",
                t.r.state().waiting_for
            );
            t.act(GameAction::DecideOptionalCost { index: 0 });
            if mode == CastPaymentMode::Manual {
                t.act(GameAction::PassPriority);
            }
            assert_eq!(t.zone("Sowing Mycospawn"), Zone::Stack, "{board}");
            assert_eq!(t.pool(), (vec![], vec![]), "{board}");
            assert_eq!(t.tapped_of(&["Forest"; 5]), 5, "{board}");
        }
    }

    // The same mana with no colorless unit among it can't pay {C}, and four Forests
    // leave {4} short. Both still pay the unkicked cost.
    let mut colored = table(&[
        (JEGANTHA, B),
        ("Chromatic Orrery", B),
        ("Sowing Mycospawn", H),
    ]);
    let orrery = colored.id("Chromatic Orrery");
    colored
        .r
        .state_mut()
        .objects
        .get_mut(&orrery)
        .unwrap()
        .tapped = true;
    colored.tap(JEGANTHA);
    colored.keep_typed(&[White]);
    colored.float("Forest", 5);
    for mut t in [colored, mycospawn(JEGANTHA, 4)] {
        t.try_cast("Sowing Mycospawn", CastPaymentMode::Auto, None, &[])
            .unwrap();
        assert!(!matches!(
            t.r.state().waiting_for,
            WaitingFor::OptionalCostChoice { .. }
        ));
        assert_eq!(t.zone("Sowing Mycospawn"), Zone::Stack);
    }
}

/// CR 107.4e + CR 601.2h: with one black mana that can't pay generic costs, {W}{W} and
/// {G}, only one division pays {2/B}{2/R}{2/G}: {B}, then {W}{W} as {2}, then {G}.
#[test]
fn hybrid_symbols_share_out_mana_that_cannot_pay_generic() {
    const REAPER: &str = "The Reaper, King No More";
    let board = |lands: &[&'static str]| {
        let mut cards = vec![(JEGANTHA, B), (REAPER, H)];
        cards.extend(lands.iter().map(|&land| (land, B)));
        let mut t = table(&cards);
        t.tap(JEGANTHA);
        t.keep_typed(&[Black]);
        t
    };

    for mode in [CastPaymentMode::Auto, CastPaymentMode::Manual] {
        let mut t = board(&[]);
        t.float("Plains", 2);
        t.assert_cast_refused(REAPER);
        t.float("Forest", 1);
        assert!(t.can_cast(REAPER));
        t.try_cast(REAPER, mode, None, &[]).unwrap();
        if mode == CastPaymentMode::Manual {
            t.act(GameAction::PassPriority);
        }
        t.assert_cast(REAPER);
        assert_eq!(t.pool(), (vec![], vec![]));
    }

    // CR 601.2g: the same division when part of the mana is still to be tapped for.
    let lands = ["Plains", "Plains", "Forest"];
    let mut t = board(&lands);
    t.try_cast(REAPER, CastPaymentMode::Auto, None, &[])
        .unwrap();
    t.assert_cast(REAPER);
    assert_eq!(t.pool(), (vec![], vec![]));
    assert_eq!(t.tapped_of(&lands), 3);
}

/// CR 107.3 + CR 601.2h: with Chromatic Orrery and K'rrik, Son of Yawgmoth, 2 life
/// pays Grenzo's {B} and Jegantha's {W} its {R}, which leaves the Plains for {X}.
/// Spending the {W} on {B} would leave nothing but the Plains for {R}.
#[test]
fn x_is_capped_by_the_best_use_of_restricted_mana() {
    let mut t = table(&[
        (JEGANTHA, B),
        ("Chromatic Orrery", B),
        ("K'rrik, Son of Yawgmoth", B),
        ("Grenzo, Dungeon Warden", H),
    ]);
    let orrery = t.id("Chromatic Orrery");
    t.r.state_mut().objects.get_mut(&orrery).unwrap().tapped = true;
    t.tap(JEGANTHA);
    t.keep_typed(&[White]);
    t.float("Plains", 1);
    assert_eq!(t.max_x("Grenzo, Dungeon Warden"), 1);
    t.act(GameAction::ChooseX { value: 1 });
    if let WaitingFor::PhyrexianPayment { shards, .. } = &t.r.state().waiting_for {
        let choices = vec![ShardChoice::PayLife; shards.len()];
        t.act(GameAction::SubmitPhyrexianChoices { choices });
    }
    t.assert_cast("Grenzo, Dungeon Warden");
    assert_eq!(t.r.state().players[0].life, 18);
    assert_eq!(t.pool(), (vec![], vec![]));
}

/// CR 107.4f + CR 106.6: K'rrik's {4} needs all four unrestricted mana, because
/// Jegantha's {W}{U}{R} can't pay any of it. The {B} is one of them, so it can't be
/// offered for a {B/P}.
#[test]
fn a_phyrexian_prompt_does_not_offer_mana_the_generic_part_needs() {
    const KRRIK: &str = "K'rrik, Son of Yawgmoth";
    for (mountains, life) in [(3, 14), (4, 16)] {
        let mut t = table(&[(JEGANTHA, B), (KRRIK, H)]);
        t.tap(JEGANTHA);
        t.keep_typed(&[White, Blue, Red]);
        t.float("Swamp", 1);
        t.float("Mountain", mountains);
        t.try_cast(KRRIK, CastPaymentMode::Auto, None, &[]).unwrap();
        let offers_mana = matches!(
            &t.r.state().waiting_for,
            WaitingFor::PhyrexianPayment { shards, .. }
                if shards.iter().any(|shard| shard.options != ShardOptions::LifeOnly)
        );
        assert_eq!(offers_mana, mountains == 4);
        if let WaitingFor::PhyrexianPayment { shards, .. } = &t.r.state().waiting_for {
            let mut choices = vec![ShardChoice::PayLife; shards.len()];
            if offers_mana {
                choices[0] = ShardChoice::PayMana;
            }
            t.act(GameAction::SubmitPhyrexianChoices { choices });
        }
        t.assert_cast(KRRIK);
        assert_eq!(t.r.state().players[0].life, life);
        assert_eq!(t.pool(), (vec![White, Blue, Red], vec![]));
    }

    // CR 601.2g: the prompt comes before the lands are tapped, when the pool alone
    // can't pay the cost. The life it offers is still accepted.
    let mut t = table(&[
        (JEGANTHA, B),
        (KRRIK, H),
        ("Plains", B),
        ("Plains", B),
        ("Plains", B),
    ]);
    t.tap(JEGANTHA);
    t.keep_typed(&[Blue, Green]);
    t.float("Swamp", 1);
    t.try_cast(KRRIK, CastPaymentMode::Auto, None, &[]).unwrap();
    t.act(GameAction::SubmitPhyrexianChoices {
        choices: vec![ShardChoice::PayLife; 3],
    });
    t.assert_cast(KRRIK);
    assert_eq!(t.r.state().players[0].life, 14);
    assert_eq!(t.tapped_of(&["Plains"; 3]), 3);
}

/// CR 107.4e + CR 601.2g: {U}{U} and the Forest pay Wildgrowth Archaic's {2/G}{2/G}. The
/// third {U} would save no land, so it stays in the pool.
#[test]
fn automatic_payment_keeps_floating_mana_that_saves_no_land() {
    const ARCHAIC: &str = "Wildgrowth Archaic";
    let mut t = table(&[(JEGANTHA, B), (ARCHAIC, H), ("Island", B), ("Forest", B)]);
    t.tap(JEGANTHA);
    t.keep_typed(&[Black]);
    t.float("Island", 3);
    t.cast(ARCHAIC, &[]);
    assert_eq!(t.tapped_of(&["Forest", "Island"]), 1);
    assert_eq!(t.pool(), (vec![Black], vec![Blue]));
}

/// CR 601.2g + CR 609.4b: with Chromatic Orrery, three floating mana pay Depth
/// Defiler's {3} and Jegantha its {U}{U}. Paying a {U} with floating mana would take
/// the Mountain as well.
#[test]
fn automatic_payment_takes_the_fewest_sources() {
    let mut t = table(&[
        (JEGANTHA, B),
        ("Chromatic Orrery", B),
        ("Mountain", B),
        ("Depth Defiler", H),
    ]);
    let orrery = t.id("Chromatic Orrery");
    t.r.state_mut().objects.get_mut(&orrery).unwrap().tapped = true;
    t.float("Mountain", 2);
    t.float("Forest", 1);
    t.try_cast("Depth Defiler", CastPaymentMode::Auto, None, &[])
        .unwrap();
    assert_eq!(t.zone("Depth Defiler"), Zone::Stack);
    assert!(t.tapped(JEGANTHA));
    assert!(!t.tapped("Mountain"));
}
