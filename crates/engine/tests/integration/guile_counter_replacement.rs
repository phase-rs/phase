//! Guile ("If a spell or ability you control would counter a spell, instead exile that spell and
//! you may play that card without paying its mana cost."), driven as the printed card.
//!
//! P0 is the active player and casts the spells; P1 controls Guile and counters them, so every
//! free play below happens on another player's turn and while the counter is still resolving
//! (CR 608.2g).
//!
//! What the rows pin, from the card's 2007-10-01 rulings:
//! - "A spell exiled this way was never actually countered." No `SpellCountered`, and nothing the
//!   counter says about a spell "countered this way" happens.
//! - "Exiling the spell is mandatory. Casting it is not." / "If you choose not to, it remains
//!   exiled and you don't get another chance to cast it."
//! - "If the spell or ability that tried to counter the spell has additional effects, it then
//!   continues to resolve."
//! - A spell that can't be countered is not affected.

use engine::database::card_db::CardDatabase;
use engine::game::effects::stack_reach::stack_entry_node_reach;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::TargetRef;
use engine::types::actions::GameAction;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    CastOfferKind, CastPaymentMode, CastingVariant, StackEntryKind, WaitingFor,
};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

fn db() -> &'static CardDatabase {
    shared_card_db().expect("the committed integration card fixture is present")
}

struct Table {
    runner: GameRunner,
    /// Every event since the table was set.
    events: Vec<GameEvent>,
}

/// Cards by owner and zone, in the order given.
struct Cards {
    p0: Vec<ObjectId>,
    p1: Vec<ObjectId>,
}

/// P0 holds `p0_hand`, P1 holds `p1_hand` and controls `p1_battlefield`. Both have ten mana of
/// each color floating and a ten-card library.
fn table(
    p0_hand: &[&'static str],
    p1_hand: &[&'static str],
    p1_battlefield: &[&'static str],
) -> (Table, Cards) {
    table_with(p0_hand, &[], p1_hand, p1_battlefield)
}

fn table_with(
    p0_hand: &[&'static str],
    p0_battlefield: &[&'static str],
    p1_hand: &[&'static str],
    p1_battlefield: &[&'static str],
) -> (Table, Cards) {
    let cards = |hand: &[&'static str], battlefield: &[&'static str]| -> Vec<_> {
        let hand = hand.iter().map(|name| (*name, Zone::Hand));
        let battlefield = battlefield.iter().map(|name| (*name, Zone::Battlefield));
        hand.chain(battlefield).collect()
    };
    table_from(
        &cards(p0_hand, p0_battlefield),
        &cards(p1_hand, p1_battlefield),
    )
}

/// The cards each player starts with, and where.
fn table_from(p0: &[(&str, Zone)], p1: &[(&str, Zone)]) -> (Table, Cards) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        let mana = [
            ManaType::White,
            ManaType::Blue,
            ManaType::Black,
            ManaType::Red,
            ManaType::Green,
        ]
        .into_iter()
        .flat_map(|kind| (0..10).map(move |_| ManaUnit::new(kind, ObjectId(0), false, vec![])))
        .collect();
        scenario.with_mana_pool(player, mana);
        for _ in 0..10 {
            scenario.add_real_card(player, "Grizzly Bears", Zone::Library, db());
        }
    }
    let mut add = |player, names: &[(&str, Zone)]| -> Vec<ObjectId> {
        names
            .iter()
            .map(|(name, zone)| scenario.add_real_card(player, name, *zone, db()))
            .collect()
    };
    let p0 = add(P0, p0);
    let p1 = add(P1, p1);
    (
        Table {
            runner: scenario.build(),
            events: Vec::new(),
        },
        Cards { p0, p1 },
    )
}

impl Table {
    fn zone(&self, id: ObjectId) -> Zone {
        self.runner.state().objects[&id].zone
    }

    fn hand(&self, player: PlayerId) -> usize {
        self.runner.state().players[player.0 as usize].hand.len()
    }

    fn act(&mut self, action: GameAction) {
        let result = self
            .runner
            .act(action.clone())
            .unwrap_or_else(|error| panic!("{action:?}: {error:?}"));
        self.events.extend(result.events);
    }

    /// The ids `SpellCountered` named, in order.
    fn countered(&self) -> Vec<ObjectId> {
        self.events
            .iter()
            .filter_map(|event| match event {
                GameEvent::SpellCountered { object_id, .. } => Some(*object_id),
                _ => None,
            })
            .collect()
    }

    /// The player with priority casts `spell`, which stays on the stack.
    fn cast(&mut self, spell: ObjectId, targets: &[ObjectId]) {
        self.runner.cast(spell).target_objects(targets).commit();
        assert_eq!(self.zone(spell), Zone::Stack, "the spell is cast");
    }

    fn give_priority_to(&mut self, player: PlayerId) {
        for _ in 0..2 {
            if matches!(self.runner.state().waiting_for,
                WaitingFor::Priority { player: holder } if holder == player)
            {
                return;
            }
            self.act(GameAction::PassPriority);
        }
        panic!("{player:?} never got priority");
    }

    /// Both players pass, so the top entry starts resolving. Stops at the first prompt.
    fn resolve_top(&mut self) {
        let depth = self.runner.state().stack.len();
        for _ in 0..2 {
            if matches!(self.runner.state().waiting_for, WaitingFor::Priority { .. })
                && self.runner.state().stack.len() == depth
            {
                self.act(GameAction::PassPriority);
            }
        }
    }

    /// P0 casts `spell`, P1 responds with `counter` and it starts resolving.
    fn counter(&mut self, spell: ObjectId, counter: ObjectId) {
        self.cast(spell, &[]);
        self.give_priority_to(P1);
        self.cast(counter, &[spell]);
        self.resolve_top();
    }

    /// Guile's controller is offered the exiled card, while the counter is still resolving.
    fn assert_offer(&self, exiled: ObjectId) {
        assert!(
            matches!(self.runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player, .. } if player == P1),
            "P1 is offered the exiled card, got {:?}",
            self.runner.state().waiting_for
        );
        assert_eq!(self.zone(exiled), Zone::Exile, "exiled before the offer");
        assert!(
            self.runner.state().resolving_stack_entry.is_some(),
            "the counter is still resolving"
        );
    }

    /// The cards P1 may play next from several exiled at once.
    fn window(&self) -> Vec<ObjectId> {
        match &self.runner.state().waiting_for {
            WaitingFor::CastOffer {
                player,
                kind: CastOfferKind::FreeCastWindow { candidates, .. },
            } if *player == P1 => candidates.clone(),
            other => panic!("expected P1's window over the exiled cards, got {other:?}"),
        }
    }

    fn answer(&mut self, accept: bool) {
        self.act(GameAction::DecideOptionalEffect { accept });
    }

    fn assert_priority(&self) {
        assert!(
            matches!(self.runner.state().waiting_for, WaitingFor::Priority { .. }),
            "nothing is left to answer, got {:?}",
            self.runner.state().waiting_for
        );
        assert!(self.runner.state().resolving_stack_entry.is_none());
    }

    /// `spell` is on the stack again, cast by `caster` for no mana.
    fn assert_recast(&self, spell: ObjectId, caster: PlayerId) {
        let entry = self
            .runner
            .state()
            .stack
            .iter()
            .find(|entry| entry.id == spell)
            .unwrap_or_else(|| panic!("{spell:?} is cast again"));
        assert_eq!(entry.controller, caster);
        assert!(
            matches!(
                entry.kind,
                StackEntryKind::Spell {
                    actual_mana_spent: 0,
                    ..
                }
            ),
            "cast without paying its mana cost: {:?}",
            entry.kind
        );
    }
}

/// CR 614.1a + CR 608.2g: the spell is exiled instead of countered, and Guile's controller casts it
/// for free at once: a sorcery, on another player's turn, while the Counterspell is resolving. It
/// then resolves for them.
#[test]
fn a_spell_that_would_be_countered_is_exiled_and_cast_for_free() {
    let (mut table, cards) = table(&["Divination"], &["Counterspell"], &["Guile"]);
    let (divination, counterspell) = (cards.p0[0], cards.p1[0]);
    table.counter(divination, counterspell);
    table.assert_offer(divination);
    table.answer(true);

    table.assert_priority();
    table.assert_recast(divination, P1);
    assert_eq!(table.zone(counterspell), Zone::Graveyard);
    assert_eq!(table.countered(), vec![], "it was never countered");

    let (p0, p1) = (table.hand(P0), table.hand(P1));
    table.resolve_top();
    assert_eq!((table.hand(P0), table.hand(P1)), (p0, p1 + 2));
    assert_eq!(table.zone(divination), Zone::Graveyard);
    assert!(table.runner.state().stack.is_empty());
}

/// "If you choose not to, it remains exiled and you don't get another chance to cast it."
#[test]
fn a_declined_card_stays_exiled_with_no_later_chance() {
    let (mut table, cards) = table(&["Shock"], &["Counterspell"], &["Guile"]);
    let (shock, counterspell) = (cards.p0[0], cards.p1[0]);
    table.cast_shock_at_p1(shock);
    table.give_priority_to(P1);
    table.cast(counterspell, &[shock]);
    table.resolve_top();
    table.assert_offer(shock);
    table.answer(false);

    table.assert_priority();
    assert_eq!(table.zone(shock), Zone::Exile);
    assert!(table.runner.state().objects[&shock]
        .casting_permissions
        .is_empty());
    assert!(table.runner.state().stack.is_empty());
    assert_eq!(table.countered(), vec![]);
}

impl Table {
    fn cast_shock_at_p1(&mut self, shock: ObjectId) {
        self.runner.cast(shock).target_player(P1).commit();
        assert_eq!(self.zone(shock), Zone::Stack);
    }
}

/// CR 601.2c: the free cast chooses its own targets, during the resolution.
#[test]
fn the_free_cast_chooses_new_targets() {
    let (mut table, cards) = table(&["Shock"], &["Counterspell"], &["Guile"]);
    let shock = cards.p0[0];
    table.cast_shock_at_p1(shock);
    table.give_priority_to(P1);
    table.cast(cards.p1[0], &[shock]);
    table.resolve_top();
    table.assert_offer(shock);
    table.answer(true);
    assert!(
        matches!(
            table.runner.state().waiting_for,
            WaitingFor::TargetSelection { player, .. } if player == P1
        ),
        "{:?}",
        table.runner.state().waiting_for
    );
    table.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P0)),
    });
    table.assert_recast(shock, P1);
    let life = table.runner.state().players[P0.0 as usize].life;
    table.resolve_top();
    assert_eq!(table.runner.state().players[P0.0 as usize].life, life - 2);
}

/// "you control": an opponent's counter counters as usual, with the same Guile on the battlefield.
#[test]
fn an_opponents_counter_is_not_replaced() {
    let (mut table, cards) = table(&["Counterspell"], &["Shock"], &["Guile"]);
    let (counterspell, shock) = (cards.p0[0], cards.p1[0]);
    table.give_priority_to(P1);
    table.runner.cast(shock).target_player(P0).commit();
    table.give_priority_to(P0);
    table.cast(counterspell, &[shock]);
    table.resolve_top();

    table.assert_priority();
    assert_eq!(table.countered(), vec![shock]);
    assert_eq!(table.zone(shock), Zone::Graveyard);
}

/// CR 101.2: nothing would be countered, so nothing is replaced and the spell resolves.
#[test]
fn a_spell_that_cant_be_countered_is_unaffected() {
    let (mut table, cards) = table(&["Volcanic Fallout"], &["Counterspell"], &["Guile"]);
    let fallout = cards.p0[0];
    table.counter(fallout, cards.p1[0]);
    table.assert_priority();
    assert_eq!(
        table.zone(cards.p1[0]),
        Zone::Graveyard,
        "the counter resolved"
    );
    assert_eq!(table.zone(fallout), Zone::Stack);
    assert_eq!(table.countered(), vec![]);
}

/// The rest of the counter resolves after the offer, whichever way it is answered, and Remand's "if
/// that spell is countered this way" doesn't return the card.
#[test]
fn remand_exiles_and_draws_after_the_offer() {
    for accept in [false, true] {
        let (mut table, cards) = table(&["Divination"], &["Remand"], &["Guile"]);
        let divination = cards.p0[0];
        table.cast(divination, &[]);
        table.give_priority_to(P1);
        table.cast(cards.p1[0], &[divination]);
        let (p0, p1) = (table.hand(P0), table.hand(P1));
        table.resolve_top();
        table.assert_offer(divination);
        assert_eq!(table.hand(P1), p1, "the draw waits for the offer");
        table.answer(accept);

        table.assert_priority();
        assert_eq!((table.hand(P0), table.hand(P1)), (p0, p1 + 1), "{accept}");
        if accept {
            table.assert_recast(divination, P1);
        } else {
            assert_eq!(table.zone(divination), Zone::Exile);
        }
    }
}

/// No Escape's own exile rider doesn't apply, but its scry is a separate instruction and still
/// happens after the offer.
#[test]
fn no_escape_still_scries_after_the_offer() {
    for accept in [false, true] {
        let (mut table, cards) = table(&["Grizzly Bears"], &["No Escape"], &["Guile"]);
        let bears = cards.p0[0];
        table.counter(bears, cards.p1[0]);
        table.assert_offer(bears);
        table.answer(accept);
        assert!(
            matches!(table.runner.state().waiting_for,
                WaitingFor::ScryChoice { player, .. } if player == P1),
            "{accept}: {:?}",
            table.runner.state().waiting_for
        );
        if accept {
            table.assert_recast(bears, P1);
        } else {
            assert_eq!(table.zone(bears), Zone::Exile);
        }
    }
}

/// Memory Lapse's library redirect and Delay's time counters apply to a spell countered this way,
/// and this one wasn't.
#[test]
fn riders_on_a_countered_spell_do_not_apply() {
    for counter in ["Memory Lapse", "Delay"] {
        let (mut table, cards) = table(&["Divination"], &[counter], &["Guile"]);
        let divination = cards.p0[0];
        table.counter(divination, cards.p1[0]);
        table.assert_offer(divination);
        table.answer(false);
        table.assert_priority();
        assert_eq!(table.zone(divination), Zone::Exile, "{counter}");
        assert_eq!(
            table.runner.state().objects[&divination]
                .counters(Reader::Outside)
                .get(&CounterType::Time),
            None,
            "{counter}"
        );
    }
}

/// CR 608.2f + CR 608.2g: Swift Silence would counter all three spells at once, whoever controls
/// them, so all are exiled before P1 plays any, and P1 plays them in the order they choose. Nothing
/// was countered this way, so no card is drawn.
#[test]
fn a_mass_counter_exiles_every_spell_and_p1_chooses_the_order() {
    for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
        let (mut table, spells) = mass_counter();
        let order = order.map(|index| spells[index]);
        let hand = table.hand(P1);
        for (played, spell) in order.into_iter().enumerate() {
            let mut left = table.window();
            left.sort_unstable();
            let mut expected = order[played..].to_vec();
            expected.sort_unstable();
            assert_eq!(left, expected);
            table.act(GameAction::FreeCastWindowChoice {
                selection: Some(spell),
            });
        }
        table.assert_priority();
        let stack: Vec<_> = table.runner.state().stack.iter().map(|e| e.id).collect();
        assert_eq!(stack, order);
        for spell in stack {
            table.assert_recast(spell, P1);
        }
        assert_eq!(table.hand(P1), hand, "no spell was countered this way");
        assert_eq!(table.countered(), vec![]);
    }
}

/// P1 plays one of the three and turns down the rest, which stay exiled for good.
#[test]
fn declined_cards_of_a_mass_counter_stay_exiled() {
    let (mut table, [divination, opt, revitalize]) = mass_counter();
    table.window();
    table.act(GameAction::FreeCastWindowChoice {
        selection: Some(opt),
    });
    table.window();
    table.act(GameAction::FreeCastWindowChoice { selection: None });
    table.assert_priority();
    table.assert_recast(opt, P1);
    for spell in [divination, revitalize] {
        assert_eq!(table.zone(spell), Zone::Exile);
        assert!(table.runner.state().objects[&spell]
            .casting_permissions
            .is_empty());
    }
}

/// P0's Divination and Opt and P1's Revitalize are on the stack when P1's Swift Silence starts to
/// resolve. All three are in exile.
fn mass_counter() -> (Table, [ObjectId; 3]) {
    let (mut table, cards) = table(
        &["Divination", "Opt"],
        &["Revitalize", "Swift Silence"],
        &["Guile"],
    );
    let spells = [cards.p0[0], cards.p0[1], cards.p1[0]];
    table.cast(spells[0], &[]);
    table.cast(spells[1], &[]);
    table.give_priority_to(P1);
    table.cast(spells[2], &[]);
    table.cast(cards.p1[1], &[]);
    table.resolve_top();
    for spell in spells {
        assert_eq!(table.zone(spell), Zone::Exile);
    }
    (table, spells)
}

/// "Unless its controller pays {4}. If they do, you incubate 2." (Assimilate Essence) and "If that
/// player doesn't, they tap all lands …" (Power Sink) ask about the payment. Playing the card is not
/// that payment.
#[test]
fn playing_the_card_is_not_the_unless_payment() {
    for accept in [false, true] {
        let (mut table, cards) = table(&["Grizzly Bears"], &["Assimilate Essence"], &["Guile"]);
        let bears = cards.p0[0];
        table.counter(bears, cards.p1[0]);
        table.act(GameAction::PayUnlessCost { pay: false });
        table.assert_offer(bears);
        table.answer(accept);
        table.assert_priority();
        assert!(
            !table
                .runner
                .state()
                .battlefield
                .iter()
                .any(|id| table.runner.state().objects[id].name.contains("Incubator")),
            "{accept}: they didn't pay"
        );
    }
}

#[test]
fn power_sink_still_taps_lands_after_the_play() {
    for accept in [false, true] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        for player in [P0, P1] {
            scenario.with_mana_pool(
                player,
                (0..5)
                    .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
                    .collect(),
            );
        }
        let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db());
        scenario.add_real_card(P1, "Guile", Zone::Battlefield, db());
        let divination = scenario.add_real_card(P0, "Divination", Zone::Hand, db());
        let power_sink = scenario.add_real_card(P1, "Power Sink", Zone::Hand, db());
        let mut table = Table {
            runner: scenario.build(),
            events: Vec::new(),
        };
        table.cast(divination, &[]);
        table.give_priority_to(P1);
        table
            .runner
            .cast(power_sink)
            .x(1)
            .target_objects(&[divination])
            .commit();
        table.resolve_top();
        table.act(GameAction::PayUnlessCost { pay: false });
        table.assert_offer(divination);
        assert!(!table.runner.state().objects[&island].tapped);
        table.answer(accept);
        table.assert_priority();
        assert!(table.runner.state().objects[&island].tapped, "{accept}");
    }
}

/// "If that spell is countered this way, its controller may put a creature card from their hand onto
/// the battlefield." (Fold into Aether): it wasn't.
#[test]
fn fold_into_aether_gives_nothing_for_a_spell_that_was_not_countered() {
    for (guile, accept) in [
        (&["Guile"][..], false),
        (&["Guile"][..], true),
        (&[][..], false),
    ] {
        let (mut table, cards) = table(
            &["Divination", "Grizzly Bears"],
            &["Fold into Aether"],
            guile,
        );
        let divination = cards.p0[0];
        table.counter(divination, cards.p1[0]);
        if guile.is_empty() {
            assert!(
                matches!(table.runner.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { player, .. } if player == P0),
                "reach guard: a countered spell gives P0 the choice, got {:?}",
                table.runner.state().waiting_for
            );
            continue;
        }
        table.assert_offer(divination);
        table.answer(accept);
        table.assert_priority();
        assert_eq!(table.zone(cards.p0[1]), Zone::Hand);
    }
}

/// CR 608.2h: "its controller" (Render Silent) is the player whose spell it was, not the player who
/// has cast the card since.
#[test]
fn the_spells_controller_is_still_the_player_who_cast_it_first() {
    for accept in [false, true] {
        let (mut table, cards) = table(
            &["Divination", "Opt"],
            &["Render Silent", "Shock"],
            &["Guile"],
        );
        let divination = cards.p0[0];
        table.counter(divination, cards.p1[0]);
        table.assert_offer(divination);
        table.answer(accept);
        table.assert_priority();
        let can_cast = |table: &Table, spell: ObjectId| {
            engine::ai_support::legal_actions(table.runner.state())
                .iter()
                .any(|action| {
                    matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell)
                })
        };
        table.give_priority_to(P0);
        assert!(!can_cast(&table, cards.p0[1]), "{accept}: P0 is silenced");
        table.act(GameAction::PassPriority);
        if accept {
            assert!(can_cast(&table, cards.p1[1]), "P1 is not");
        }
    }
}

/// CR 608.2h: "that spell's controller" (Broken Ambitions) is read after the clash, several actions
/// after P1 cast the card. It is still P0.
#[test]
fn a_later_instruction_still_names_the_first_spells_controller() {
    for accept in [false, true] {
        let (mut table, cards) = table(&["Opt"], &["Broken Ambitions", "Divination"], &["Guile"]);
        let opt = cards.p0[0];
        // P1 wins the clash: Divination over Grizzly Bears.
        let divination = cards.p1[1];
        let p1 = &mut table.runner.state_mut().players[P1.0 as usize];
        p1.hand.retain(|id| *id != divination);
        p1.library.push_front(divination);
        table
            .runner
            .state_mut()
            .objects
            .get_mut(&divination)
            .expect("in P1's hand")
            .zone = Zone::Library;

        table.cast(opt, &[]);
        table.give_priority_to(P1);
        table
            .runner
            .cast(cards.p1[0])
            .x(1)
            .target_objects(&[opt])
            .commit();
        table.resolve_top();
        table.act(GameAction::PayUnlessCost { pay: false });
        table.assert_offer(opt);
        table.answer(accept);
        let mut clashed = 0;
        while let WaitingFor::ClashCardPlacement { .. } = table.runner.state().waiting_for {
            clashed += 1;
            table.act(GameAction::ChooseTopOrBottom { top: true });
        }
        assert_eq!(clashed, 2, "both players place their card");
        table.assert_priority();
        let milled = |table: &Table, player: PlayerId| {
            table.runner.state().players[player.0 as usize]
                .graveyard
                .iter()
                .filter(|id| **id != cards.p1[0])
                .count()
        };
        assert_eq!((milled(&table, P0), milled(&table, P1)), (4, 0), "{accept}");
    }
}

/// The controller of a spell is not its owner: P0 has cast P1's Opt with their own Guile when P1
/// counters it with Undermine ("Its controller loses 3 life.").
#[test]
fn the_controller_of_a_spell_someone_else_owns_is_remembered() {
    for accept in [false, true] {
        let (mut table, cards) = table_with(
            &["Counterspell"],
            &["Guile"],
            &["Opt", "Undermine"],
            &["Guile"],
        );
        let opt = cards.p1[0];
        table.give_priority_to(P1);
        table.cast(opt, &[]);
        table.give_priority_to(P0);
        table.cast(cards.p0[0], &[opt]);
        table.resolve_top();
        table.act(GameAction::DecideOptionalEffect { accept: true });
        table.assert_recast(opt, P0);

        table.give_priority_to(P1);
        table.cast(cards.p1[1], &[opt]);
        let life =
            |table: &Table| [P0, P1].map(|p| table.runner.state().players[p.0 as usize].life);
        let before = life(&table);
        table.resolve_top();
        table.assert_offer(opt);
        table.answer(accept);
        table.assert_priority();
        assert_eq!(life(&table), [before[0] - 3, before[1]], "{accept}");
    }
}

/// CR 608.2h: "If the amount of mana spent to cast that spell was less than its mana value, you draw
/// a card." (Unravel) asks about P0's Divination, which was paid for, not P1's, which was free.
#[test]
fn unravel_asks_about_the_mana_spent_on_the_first_spell() {
    for accept in [false, true] {
        let (mut table, cards) = table(&["Divination"], &["Unravel"], &["Guile"]);
        let divination = cards.p0[0];
        table.cast(divination, &[]);
        table.give_priority_to(P1);
        table.cast(cards.p1[0], &[divination]);
        let hand = table.hand(P1);
        table.resolve_top();
        table.assert_offer(divination);
        table.answer(accept);
        table.assert_priority();
        assert_eq!(table.hand(P1), hand, "{accept}: three mana was spent");
    }
}

/// Reach guard for the row above: a Divination that was cast for free does draw Unravel's card.
#[test]
fn unravel_draws_for_a_spell_cast_for_free() {
    let (mut table, cards) = table_with(
        &["Divination", "Unravel"],
        &[],
        &["Counterspell"],
        &["Guile"],
    );
    let divination = cards.p0[0];
    table.counter(divination, cards.p1[0]);
    table.assert_offer(divination);
    table.answer(true);
    table.assert_recast(divination, P1);
    table.give_priority_to(P0);
    table.cast(cards.p0[1], &[divination]);
    let hand = table.hand(P0);
    table.resolve_top();
    table.assert_priority();
    assert_eq!(table.countered(), vec![divination]);
    assert_eq!(table.hand(P0), hand + 1);
}

impl Table {
    /// Pass priority, declaring no attackers, until something else is asked or `done`.
    fn advance_until(&mut self, done: impl Fn(&Table) -> bool) {
        for _ in 0..80 {
            if done(self) {
                return;
            }
            match self.runner.state().waiting_for {
                WaitingFor::Priority { .. } => self.act(GameAction::PassPriority),
                WaitingFor::DeclareAttackers { .. } => self.act(GameAction::DeclareAttackers {
                    attacks: vec![],
                    bands: vec![],
                }),
                _ => return,
            }
        }
        panic!("never got there: {:?}", self.runner.state().waiting_for);
    }
}

/// CR 608.2h: "Its controller may draw up to two cards at the beginning of the next turn's upkeep."
/// (Arcane Denial). By then the Grizzly Bears P0 cast is P1's creature.
#[test]
fn a_delayed_instruction_names_the_first_spells_controller() {
    for accept in [false, true] {
        let (mut table, cards) = table(&["Grizzly Bears"], &["Arcane Denial"], &["Guile"]);
        let bears = cards.p0[0];
        table.counter(bears, cards.p1[0]);
        table.assert_offer(bears);
        table.answer(accept);
        if accept {
            table.resolve_top();
            assert_eq!(table.runner.state().objects[&bears].controller, P1);
            assert_eq!(table.zone(bears), Zone::Battlefield);
        }
        table.advance_until(|_| false);
        assert_eq!(table.runner.state().phase, Phase::Upkeep);
        let asked = match &table.runner.state().waiting_for {
            WaitingFor::OrderTriggers { .. } => {
                engine::game::triggers::drain_order_triggers_with_identity(
                    table.runner.state_mut(),
                );
                table.advance_until(|_| false);
                table.runner.state().waiting_for.acting_player()
            }
            other => other.acting_player(),
        };
        assert_eq!(
            asked,
            Some(P0),
            "{accept}: {:?}",
            table.runner.state().waiting_for
        );
    }
}

/// CR 608.2h: "Add an amount of {C} equal to the amount of mana spent to cast that spell at the
/// beginning of your next main phase." (Mana Sculpt): three was spent on P0's Divination, whatever P1
/// does with the card.
#[test]
fn a_delayed_amount_is_the_mana_spent_on_the_first_spell() {
    for accept in [false, true] {
        let (mut table, cards) = table(
            &["Divination"],
            &["Mana Sculpt"],
            &["Guile", "Prodigal Sorcerer"],
        );
        let divination = cards.p0[0];
        table.counter(divination, cards.p1[0]);
        table.assert_offer(divination);
        table.answer(accept);
        let colorless = |table: &Table| {
            table.runner.state().players[P1.0 as usize]
                .mana_pool
                .count_color(ManaType::Colorless)
        };
        table.advance_until(|table| {
            let state = table.runner.state();
            state.active_player == P1
                && state.phase == Phase::PreCombatMain
                && state.stack.is_empty()
                && colorless(table) > 0
                || state.phase == Phase::BeginCombat && state.active_player == P1
        });
        assert_eq!(colorless(&table), 3, "{accept}");
    }
}

/// CR 202.3e + CR 608.2h: "Its controller gains life equal to its mana value." (Illumination) reads
/// the spell as it left the stack, so the X chosen for Walking Ballista ({X}{X}) counts. No Guile.
#[test]
fn a_countered_spells_mana_value_keeps_its_x() {
    let (mut table, cards) = table(&["Walking Ballista"], &["Illumination"], &[]);
    let ballista = cards.p0[0];
    table.runner.cast(ballista).x(2).commit();
    table.give_priority_to(P1);
    table.cast(cards.p1[0], &[ballista]);
    let life = table.runner.state().players[P0.0 as usize].life;
    table.resolve_top();
    table.assert_priority();
    assert_eq!(table.countered(), vec![ballista]);
    assert_eq!(table.runner.state().players[P0.0 as usize].life, life + 4);
}

/// Countering an ability is not countering a spell: P1's Stifle counters P1's own ping.
#[test]
fn a_countered_ability_is_not_replaced() {
    let (mut table, cards) = table(&[], &["Stifle"], &["Guile", "Prodigal Sorcerer"]);
    let sorcerer = table
        .runner
        .state()
        .battlefield
        .iter()
        .copied()
        .find(|id| table.runner.state().objects[id].name == "Prodigal Sorcerer")
        .expect("on the battlefield");
    table.give_priority_to(P1);
    table.act(GameAction::ActivateAbility {
        source_id: sorcerer,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    });
    table.act(GameAction::ChooseTarget {
        target: Some(TargetRef::Player(P0)),
    });
    let ping = table.runner.state().stack.back().expect("the ping").id;
    let life = table.runner.state().players[P0.0 as usize].life;
    table.cast(cards.p1[0], &[ping]);
    table.resolve_top();
    table.assert_priority();
    assert_eq!(table.countered(), vec![ping]);
    assert!(table.runner.state().stack.is_empty());
    assert_eq!(table.runner.state().players[P0.0 as usize].life, life);
}

/// CR 108.2 + CR 707.10: a copy of a spell is exiled, but it isn't a card, so there is nothing to
/// play.
#[test]
fn a_copy_of_a_spell_is_exiled_without_an_offer() {
    let (mut table, cards) = table(&["Divination", "Twincast"], &["Counterspell"], &["Guile"]);
    let (divination, twincast) = (cards.p0[0], cards.p0[1]);
    table.cast(divination, &[]);
    table.cast(twincast, &[divination]);
    table.resolve_top();
    let copy = table.runner.state().stack.back().expect("the copy").id;
    assert_ne!(copy, divination, "Twincast copied the spell");
    table.give_priority_to(P1);
    table.cast(cards.p1[0], &[copy]);
    table.resolve_top();

    table.assert_priority();
    assert_eq!(table.countered(), vec![]);
    assert!(table.runner.state().stack.iter().all(|e| e.id != copy));
    assert_eq!(
        table.zone(divination),
        Zone::Stack,
        "the original is untouched"
    );
}

/// CR 616.1f: once one Guile has exiled the spell it is no longer being countered, so the second has
/// nothing to replace: one offer, and no ordering choice.
#[test]
fn two_guiles_make_one_offer() {
    let (mut table, cards) = table(&["Divination"], &["Counterspell"], &["Guile", "Guile"]);
    let divination = cards.p0[0];
    table.counter(divination, cards.p1[0]);
    table.assert_offer(divination);
    table.answer(false);
    table.assert_priority();
    assert_eq!(table.zone(divination), Zone::Exile);
}

/// CR 118.12: Mana Leak counters only when its cost goes unpaid.
#[test]
fn mana_leak_is_replaced_only_when_unpaid() {
    for pay in [false, true] {
        let (mut table, cards) = table(&["Divination"], &["Mana Leak"], &["Guile"]);
        let divination = cards.p0[0];
        table.counter(divination, cards.p1[0]);
        assert!(
            matches!(
                table.runner.state().waiting_for,
                WaitingFor::UnlessPayment { .. }
            ),
            "{:?}",
            table.runner.state().waiting_for
        );
        table.act(GameAction::PayUnlessCost { pay });
        if pay {
            table.assert_priority();
            assert_eq!(table.zone(divination), Zone::Stack);
        } else {
            table.assert_offer(divination);
            table.answer(true);
            table.assert_priority();
            table.assert_recast(divination, P1);
        }
        assert_eq!(table.countered(), vec![]);
    }
}

/// CR 616.1g: the counter is replaced before its move to the graveyard exists, so Rest in Peace
/// never competes with Guile.
#[test]
fn rest_in_peace_does_not_compete() {
    let (mut table, cards) = table(
        &["Divination"],
        &["Counterspell"],
        &["Guile", "Rest in Peace"],
    );
    let divination = cards.p0[0];
    table.counter(divination, cards.p1[0]);
    table.assert_offer(divination);
    table.answer(true);
    table.assert_priority();
    table.assert_recast(divination, P1);
}

/// CR 701.18b + CR 712.9 + CR 305.3: "play" covers Sea Gate Restoration's land face, but it isn't
/// P1's turn, so only the spell can be played.
#[test]
fn a_modal_card_is_cast_as_a_spell_on_another_players_turn() {
    let (mut table, cards) = table(&["Sea Gate Restoration"], &["Counterspell"], &["Guile"]);
    let sea_gate = cards.p0[0];
    table.counter(sea_gate, cards.p1[0]);
    table.assert_offer(sea_gate);
    table.answer(true);
    table.assert_priority();
    table.assert_recast(sea_gate, P1);
}

/// CR 701.18b + CR 305.2a: on their own turn, Guile's controller may play that same card as a land.
/// They counter their own spell to get it.
#[test]
fn a_modal_card_can_be_played_as_a_land_on_your_own_turn() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.with_mana_pool(
        P0,
        (0..12)
            .map(|_| ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]))
            .collect(),
    );
    scenario.add_real_card(P0, "Guile", Zone::Battlefield, db());
    let sea_gate = scenario.add_real_card(P0, "Sea Gate Restoration", Zone::Hand, db());
    let counterspell = scenario.add_real_card(P0, "Counterspell", Zone::Hand, db());
    let mut table = Table {
        runner: scenario.build(),
        events: Vec::new(),
    };
    table.cast(sea_gate, &[]);
    table.cast(counterspell, &[sea_gate]);
    table.resolve_top();
    table.answer(true);
    assert!(
        matches!(
            table.runner.state().waiting_for,
            WaitingFor::ModalFaceChoice { .. }
        ),
        "{:?}",
        table.runner.state().waiting_for
    );
    table.act(GameAction::ChooseModalFace { back_face: true });
    if let WaitingFor::ReplacementChoice { .. } = table.runner.state().waiting_for {
        table.act(GameAction::ChooseReplacement { index: 1 });
    }
    table.assert_priority();
    assert_eq!(table.zone(sea_gate), Zone::Battlefield);
    assert_eq!(
        table.runner.state().players[P0.0 as usize].lands_played_this_turn,
        1
    );
}

/// Dauthi Voidwalker: "If a card would be put into an opponent's graveyard from anywhere, instead
/// exile it with a void counter on it." Its effect and flashback's own exile (CR 702.34a) are
/// ordered by the spell's controller (CR 616.1), which pauses a counter.
const DAUTHI: &str = "Dauthi Voidwalker";

impl Table {
    fn cast_with_flashback(&mut self, spell: ObjectId, targets: &[ObjectId]) {
        self.runner
            .cast(spell)
            .casting_variant(CastingVariant::Flashback)
            .target_objects(targets)
            .commit();
        assert_eq!(self.zone(spell), Zone::Stack, "the spell is cast");
    }

    /// `player` orders flashback's exile of `spell` against `dauthi`'s, and picks `source`'s.
    fn choose_exile(
        &mut self,
        player: PlayerId,
        spell: ObjectId,
        dauthi: ObjectId,
        source: ObjectId,
    ) {
        let WaitingFor::ReplacementChoice {
            player: chooser,
            candidates,
            ..
        } = &self.runner.state().waiting_for
        else {
            panic!(
                "expected the exile choice, got {:?}",
                self.runner.state().waiting_for
            );
        };
        assert_eq!(*chooser, player);
        let mut sources: Vec<_> = candidates.iter().map(|c| c.source_id).collect();
        let index = sources.iter().position(|id| *id == source).unwrap();
        sources.sort_unstable();
        let mut expected = vec![spell, dauthi];
        expected.sort_unstable();
        assert_eq!(sources, expected);
        self.act(GameAction::ChooseReplacement { index });
    }

    fn void_counters(&self, card: ObjectId) -> u32 {
        assert_eq!(self.zone(card), Zone::Exile);
        self.runner.state().objects[&card]
            .counters(Reader::Outside)
            .get(&CounterType::Generic("void".into()))
            .copied()
            .unwrap_or(0)
    }
}

/// CR 608.2c + CR 616.1: without Guile, Undermine's "Its controller loses 3 life." waits for the
/// choice of how the countered flashback spell is exiled, and still names its controller.
#[test]
fn a_countered_flashback_spells_controller_loses_life_after_the_exile_choice() {
    for void in [0, 1] {
        let (mut table, cards) = table_from(
            &[("Think Twice", Zone::Graveyard)],
            &[("Undermine", Zone::Hand), (DAUTHI, Zone::Battlefield)],
        );
        let (think_twice, dauthi) = (cards.p0[0], cards.p1[1]);
        table.cast_with_flashback(think_twice, &[]);
        table.give_priority_to(P1);
        table.cast(cards.p1[0], &[think_twice]);
        let life = |table: &Table| table.runner.state().players[P0.0 as usize].life;
        let before = life(&table);
        table.resolve_top();
        assert_eq!(life(&table), before, "the life loss waits for the choice");
        let source = if void == 1 { dauthi } else { think_twice };
        table.choose_exile(P0, think_twice, dauthi, source);
        table.assert_priority();
        assert_eq!(life(&table), before - 3);
        assert_eq!(table.void_counters(think_twice), void);
        assert_eq!(table.countered(), vec![think_twice]);
    }
}

/// CR 701.6a + CR 608.2c: a flashback spell whose exile is still being chosen has been countered
/// already, so Fold into Aether's "If that spell is countered this way" holds once it is.
#[test]
fn a_countered_flashback_spell_was_countered_this_way_after_the_exile_choice() {
    for void in [0, 1] {
        let (mut table, cards) = table_from(
            &[
                ("Think Twice", Zone::Graveyard),
                ("Grizzly Bears", Zone::Hand),
            ],
            &[
                ("Fold into Aether", Zone::Hand),
                (DAUTHI, Zone::Battlefield),
            ],
        );
        let (think_twice, bears, dauthi) = (cards.p0[0], cards.p0[1], cards.p1[1]);
        table.cast_with_flashback(think_twice, &[]);
        table.give_priority_to(P1);
        table.cast(cards.p1[0], &[think_twice]);
        table.resolve_top();
        let source = if void == 1 { dauthi } else { think_twice };
        table.choose_exile(P0, think_twice, dauthi, source);
        assert_eq!(table.void_counters(think_twice), void);
        assert!(
            matches!(table.runner.state().waiting_for,
                WaitingFor::OptionalEffectChoice { player, .. } if player == P0),
            "P0 may put a creature onto the battlefield, got {:?}",
            table.runner.state().waiting_for
        );
        table.answer(true);
        if matches!(
            table.runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ) {
            table.act(GameAction::SelectCards { cards: vec![bears] });
        }
        table.assert_priority();
        assert_eq!(table.zone(bears), Zone::Battlefield);
    }
}

/// CR 616.1g: Guile replaces the counter before any move is proposed, and its own move already goes
/// to exile, so neither flashback nor Dauthi Voidwalker has anything to replace. Played from exile,
/// the card has no flashback: only Dauthi's effect applies when it resolves.
#[test]
fn a_flashback_spell_is_offered_with_no_exile_choice() {
    for accept in [false, true] {
        let (mut table, cards) = table_from(
            &[("Think Twice", Zone::Graveyard)],
            &[
                ("Counterspell", Zone::Hand),
                ("Guile", Zone::Battlefield),
                (DAUTHI, Zone::Battlefield),
            ],
        );
        let think_twice = cards.p0[0];
        table.cast_with_flashback(think_twice, &[]);
        table.give_priority_to(P1);
        table.cast(cards.p1[0], &[think_twice]);
        table.resolve_top();
        table.assert_offer(think_twice);
        assert_eq!(table.void_counters(think_twice), 0);
        table.answer(accept);
        table.assert_priority();
        assert_eq!(table.countered(), vec![]);
        if accept {
            table.assert_recast(think_twice, P1);
            let hand = table.hand(P1);
            table.resolve_top();
            table.assert_priority();
            assert_eq!(table.hand(P1), hand + 1);
            assert_eq!(table.void_counters(think_twice), 1);
        } else {
            assert_eq!(table.void_counters(think_twice), 0);
        }
    }
}

/// Two flashback spells countered at once raise no order of decisions either: both are in P1's one
/// window (CR 608.2f + CR 608.2g).
#[test]
fn flashback_spells_of_a_mass_counter_are_offered_together() {
    let (mut table, cards) = table_from(
        &[("Think Twice", Zone::Graveyard); 2],
        &[
            ("Swift Silence", Zone::Hand),
            ("Guile", Zone::Battlefield),
            (DAUTHI, Zone::Battlefield),
        ],
    );
    for spell in &cards.p0 {
        table.cast_with_flashback(*spell, &[]);
    }
    table.give_priority_to(P1);
    table.cast(cards.p1[0], &[]);
    table.resolve_top();
    let mut offered = table.window();
    offered.sort_unstable();
    assert_eq!(offered, cards.p0);
    for spell in &cards.p0 {
        assert_eq!(table.void_counters(*spell), 0);
        table.act(GameAction::FreeCastWindowChoice {
            selection: Some(*spell),
        });
    }
    table.assert_priority();
    for spell in &cards.p0 {
        table.assert_recast(*spell, P1);
    }
}

/// CR 608.2c + CR 608.2n: Remand, cast with the flashback Snapcaster Mage gave it, makes the offer,
/// then draws, and only then leaves the stack, where P1 orders its two exiles.
#[test]
fn a_counter_with_flashback_offers_draws_and_then_chooses_its_own_exile() {
    for (accept, void) in [(false, 0), (false, 1), (true, 0), (true, 1)] {
        let (mut table, cards) = table_from(
            &[("Divination", Zone::Hand), (DAUTHI, Zone::Battlefield)],
            &[
                ("Remand", Zone::Graveyard),
                ("Snapcaster Mage", Zone::Hand),
                ("Guile", Zone::Battlefield),
            ],
        );
        let (divination, dauthi, remand) = (cards.p0[0], cards.p0[1], cards.p1[0]);
        table.give_priority_to(P1);
        table.cast(cards.p1[1], &[]);
        table.resolve_top();
        if matches!(
            table.runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ) {
            table.act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(remand)),
            });
        }
        table.resolve_top();
        assert!(table.runner.state().stack.is_empty());

        table.give_priority_to(P0);
        table.cast(divination, &[]);
        table.give_priority_to(P1);
        table.cast_with_flashback(remand, &[divination]);
        let hand = table.hand(P1);
        table.resolve_top();
        table.assert_offer(divination);
        assert_eq!(table.hand(P1), hand, "the draw waits for the offer");
        table.answer(accept);
        assert_eq!(table.hand(P1), hand + 1, "drawn before Remand leaves");
        let source = if void == 1 { dauthi } else { remand };
        table.choose_exile(P1, remand, dauthi, source);

        table.assert_priority();
        assert_eq!(table.void_counters(remand), void);
        assert_eq!(table.hand(P1), hand + 1);
        assert_eq!(table.countered(), vec![]);
        if accept {
            table.assert_recast(divination, P1);
        } else {
            assert_eq!(table.zone(divination), Zone::Exile);
        }
    }
}

/// Guile adds an instruction to a counter its controller resolves, so the forecast of what that
/// counter acts on has no answer. An opponent's counter is still answered.
#[test]
fn the_forecast_of_a_counter_guile_replaces_is_unanswered() {
    for (guile_owner, answered) in [(P0, true), (P1, false)] {
        let guile = &[("Guile", Zone::Battlefield)][..];
        let (p0_extra, p1_extra) = if guile_owner == P0 {
            (guile, &[][..])
        } else {
            (&[][..], guile)
        };
        let (mut table, cards) = table_from(
            &[&[("Divination", Zone::Hand)], p0_extra].concat(),
            &[&[("Counterspell", Zone::Hand)], p1_extra].concat(),
        );
        let divination = cards.p0[0];
        table.cast(divination, &[]);
        table.give_priority_to(P1);
        table.cast(cards.p1[0], &[divination]);
        let entry = table.runner.state().stack.back().expect("the Counterspell");
        let reach = stack_entry_node_reach(table.runner.state(), entry);
        assert_eq!(
            reach[0].acted_on.contains(&TargetRef::Object(divination)),
            answered,
            "{guile_owner:?}"
        );
    }
}
