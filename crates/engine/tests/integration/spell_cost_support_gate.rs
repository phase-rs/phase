//! Every spell cost is paid or never offered (CR 601.2h): a cost the engine has no
//! payment for makes the spell, the option or the flashback cast unavailable, and
//! Land Grant's "reveal your hand" is paid.

use engine::ai_support::legal_actions;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::visibility::filter_state_for_viewer;
use engine::types::ability::{AbilityCost, AdditionalCost};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{FlashbackCost, Keyword};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::zones::Zone;

const PROCESSOR_ASSAULT: &str = "Devoid (This card has no color.)\nAs an additional cost to cast this spell, put a card an opponent owns from exile into that player's graveyard.\nProcessor Assault deals 5 damage to target creature.";
const CALLER_OF_THE_HUNT: &str = "As an additional cost to cast this spell, choose a creature type.\nCaller of the Hunt's power and toughness are each equal to the number of creatures of the chosen type on the battlefield.";
const LIQUID_FIRE: &str = "As an additional cost to cast this spell, choose a number between 0 and 5.\nLiquid Fire deals X damage to target creature and 5 minus X damage to that creature's controller, where X is the chosen number.";
const BURN_AT_THE_STAKE: &str = "As an additional cost to cast this spell, tap any number of untapped creatures you control.\nBurn at the Stake deals damage to any target equal to three times the number of creatures tapped this way.";
const GREATEST_SHOW: &str = "(As this Saga enters and after your draw step, add a lore counter. Sacrifice after III.)\nAs an additional cost to cast this spell, exile five instant and/or sorcery cards you own with the same artist and different names from outside the game.\nI, II, III — Choose one of the exiled cards at random. You may cast it without paying its mana cost.";
const URGENT_NECROPSY: &str = "As an additional cost to cast this spell, collect evidence X, where X is the total mana value of the permanents this spell targets.\nDestroy up to one target artifact, up to one target creature, up to one target enchantment, and up to one target planeswalker.";
const PRIMITIVE_JUSTICE: &str = "As an additional cost to cast this spell, you may pay {1}{R} and/or {1}{G} any number of times.\nDestroy target artifact. For each additional {1}{R} you paid, destroy another target artifact. For each additional {1}{G} you paid, destroy another target artifact, and you gain 1 life.";
const TASTE_OF_PARADISE: &str = "As an additional cost to cast this spell, you may pay {1}{G} any number of times.\nYou gain 3 life plus an additional 3 life for each additional {1}{G} you paid.";
const EXPLOSIVE_SINGULARITY: &str = "As an additional cost to cast this spell, you may tap any number of untapped creatures you control. This spell costs {1} less to cast for each creature tapped this way.\nExplosive Singularity deals 10 damage to any target.";
const LIGHT_UP_THE_NIGHT: &str = "Light Up the Night deals X damage to any target. It deals X plus 1 damage instead if that target is a creature or planeswalker.\nFlashback—{3}{R}, Remove X loyalty counters from among planeswalkers you control. If you cast this spell this way, X can't be 0. (You may cast this card from your graveyard for its flashback cost. Then exile it.)";
const FLASH_OF_INSIGHT: &str = "Look at the top X cards of your library. Put one of them into your hand and the rest on the bottom of your library in any order.\nFlashback—{1}{U}, Exile X blue cards from your graveyard. (You may cast this card from your graveyard for its flashback cost, then exile it. You can't exile Flash of Insight to pay for its own flashback cost.)";
const SPINNING_DARKNESS: &str = "You may exile the top three black cards of your graveyard rather than pay this spell's mana cost.\nSpinning Darkness deals 3 damage to target nonblack creature. You gain 3 life.";
const CHILL_HAUNTING: &str = "As an additional cost to cast this spell, exile X creature cards from your graveyard.\nTarget creature gets -X/-X until end of turn.";
const FEED_THE_CYCLE: &str = "As an additional cost to cast this spell, forage or pay {B}. (To forage, exile three cards from your graveyard or sacrifice a Food.)\nDestroy target creature or planeswalker.";
const TRAVERSE_VALLEY: &str = "Kicker—Forage.\nSeek a nonbasic land card. If this spell was kicked, put that card onto the battlefield tapped.";
const LAND_GRANT: &str = "If you have no land cards in hand, you may reveal your hand rather than pay this spell's mana cost.\nSearch your library for a Forest card, reveal that card, put it into your hand, then shuffle.";
const REACH_THROUGH_MISTS: &str = "Draw a card.";
const COUNTERSPELL: &str = "Counter target spell.";
const THALIA: &str = "First strike\nNoncreature spells cost {1} more to cast.";

fn units(kinds: &[(ManaType, usize)]) -> Vec<ManaUnit> {
    kinds
        .iter()
        .flat_map(|(kind, n)| {
            std::iter::repeat_with(move || ManaUnit::new(*kind, ObjectId(0), false, vec![]))
                .take(*n)
        })
        .collect()
}

/// More than any cost in this file asks for.
fn full_mana() -> Vec<ManaUnit> {
    units(&[
        (ManaType::White, 12),
        (ManaType::Blue, 12),
        (ManaType::Black, 12),
        (ManaType::Red, 12),
        (ManaType::Green, 12),
        (ManaType::Colorless, 12),
    ])
}

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        generic,
        shards: shards.to_vec(),
    }
}

fn scenario() -> GameScenario {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

fn cast_action(runner: &GameRunner, spell: ObjectId, payment_mode: CastPaymentMode) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode,
    }
}

fn offered(runner: &GameRunner, spell: ObjectId) -> bool {
    legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
    )
}

/// The spell is not offered, and submitting the cast anyway changes nothing: a
/// spell with a target or an X to announce is refused when its costs come to be
/// paid (CR 601.2h + CR 734.1).
fn assert_not_castable(runner: &mut GameRunner, spell: ObjectId) {
    let from = zone(runner, spell);
    let mana = runner.state().players[0].mana_pool.total();
    assert!(!offered(runner, spell), "the cast must not be offered");
    let action = cast_action(runner, spell, CastPaymentMode::Auto);
    let mut result = runner.act(action);
    while result.is_ok() {
        let answer = match &runner.state().waiting_for {
            WaitingFor::TargetSelection { selection, .. } => GameAction::ChooseTarget {
                target: selection.current_legal_targets.first().cloned(),
            },
            WaitingFor::ChooseXValue { .. } => GameAction::ChooseX { value: 1 },
            _ => break,
        };
        result = runner.act(answer);
    }
    // A required cost refuses the last target choice and leaves the announcement
    // open; cancelling it undoes the cast.
    if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
        assert!(
            result.is_err(),
            "the cast must be refused, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::CancelCast)
            .expect("cancel the refused cast");
    }
    assert_eq!(zone(runner, spell), from);
    assert!(runner.state().stack.is_empty());
    assert_eq!(runner.state().players[0].mana_pool.total(), mana);
}

/// CR 601.2h: a required cost without a payment makes the spell uncastable.
#[test]
fn a_required_cost_the_engine_cannot_pay_is_not_castable() {
    for name in [
        "Processor Assault",
        "Caller of the Hunt",
        "Liquid Fire",
        "Burn at the Stake",
        "Greatest Show in the Multiverse",
        "Urgent Necropsy",
    ] {
        let mut scenario = scenario();
        scenario.add_creature(P1, "Grizzly Bears", 2, 2);
        let mut sorcery = |name: &str, instant: bool, text: &str, mana_cost: ManaCost| {
            scenario
                .add_spell_to_hand_from_oracle(P0, name, instant, text)
                .with_mana_cost(mana_cost)
                .id()
        };
        let red = ManaCostShard::Red;
        let spell = match name {
            "Processor Assault" => sorcery(name, false, PROCESSOR_ASSAULT, cost(1, &[red])),
            "Liquid Fire" => sorcery(name, false, LIQUID_FIRE, cost(4, &[red, red])),
            "Burn at the Stake" => {
                sorcery(name, false, BURN_AT_THE_STAKE, cost(2, &[red, red, red]))
            }
            "Urgent Necropsy" => sorcery(
                name,
                true,
                URGENT_NECROPSY,
                cost(2, &[ManaCostShard::Black, ManaCostShard::Green]),
            ),
            "Caller of the Hunt" => scenario
                .add_creature_to_hand_from_oracle(P0, name, 0, 0, CALLER_OF_THE_HUNT)
                .with_mana_cost(cost(2, &[ManaCostShard::Green]))
                .id(),
            _ => scenario
                .add_artifact_to_hand_from_oracle(P0, name, GREATEST_SHOW)
                .as_enchantment()
                .with_subtypes(vec!["Saga"])
                .with_mana_cost(cost(7, &[]))
                .id(),
        };
        scenario.with_mana_pool(P0, full_mana());
        let mut runner = scenario.build();
        assert!(
            matches!(
                runner.state().objects[&spell].additional_cost,
                Some(AdditionalCost::Required(AbilityCost::EffectCost { .. }))
            ),
            "{name}: expected a required instruction cost, got {:?}",
            runner.state().objects[&spell].additional_cost
        );
        assert_not_castable(&mut runner, spell);
    }
}

/// CR 601.2b: an optional cost without a payment is not offered.
#[test]
fn an_optional_cost_the_engine_cannot_pay_is_not_offered() {
    let red = ManaCostShard::Red;
    for (name, text, mana_cost) in [
        ("Primitive Justice", PRIMITIVE_JUSTICE, cost(1, &[red])),
        (
            "Taste of Paradise",
            TASTE_OF_PARADISE,
            cost(3, &[ManaCostShard::Green]),
        ),
        (
            "Explosive Singularity",
            EXPLOSIVE_SINGULARITY,
            cost(8, &[red, red]),
        ),
    ] {
        let mut scenario = scenario();
        scenario.add_creature(P0, "Grizzly Bears", 2, 2);
        scenario
            .add_creature(P1, "Ornithopter", 0, 2)
            .as_artifact_creature();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, name, false, text)
            .with_mana_cost(mana_cost)
            .id();
        scenario.with_mana_pool(P0, full_mana());
        let mut runner = scenario.build();
        assert!(
            matches!(
                runner.state().objects[&spell].additional_cost,
                Some(AdditionalCost::Optional {
                    cost: AbilityCost::EffectCost { .. },
                    ..
                })
            ),
            "{name}: expected an optional instruction cost, got {:?}",
            runner.state().objects[&spell].additional_cost
        );

        let action = cast_action(&runner, spell, CastPaymentMode::Auto);
        runner.act(action).expect("the spell is castable");
        while let WaitingFor::TargetSelection { selection, .. } = &runner.state().waiting_for {
            let target = selection.current_legal_targets.first().cloned();
            runner
                .act(GameAction::ChooseTarget { target })
                .expect("target selection");
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "{name}: no cost prompt expected, got {:?}",
            runner.state().waiting_for
        );
        assert_eq!(zone(&runner, spell), Zone::Stack);
        runner.resolve_top();
        assert_eq!(zone(&runner, spell), Zone::Graveyard);
    }
}

/// CR 702.34a + CR 601.2h: a flashback cost without a payment gives no flashback
/// cast; the card is still castable from hand.
#[test]
fn light_up_the_night_and_flash_of_insight_have_no_flashback_cast() {
    for (name, instant, text, shard, generic, x) in [
        (
            "Light Up the Night",
            false,
            LIGHT_UP_THE_NIGHT,
            ManaCostShard::Red,
            0,
            1,
        ),
        (
            "Flash of Insight",
            true,
            FLASH_OF_INSIGHT,
            ManaCostShard::Blue,
            1,
            0,
        ),
    ] {
        let mut scenario = scenario();
        scenario.add_planeswalker_from_oracle(P0, "Chandra", "Chandra", 5, "");
        scenario
            .add_spell_to_graveyard(P0, "Opt", true)
            .with_color(vec![ManaColor::Blue]);
        let mana_cost = cost(generic, &[ManaCostShard::X, shard]);
        let buried = scenario
            .add_spell_to_graveyard(P0, name, instant)
            .from_oracle_text_with_keywords(&["Flashback"], text)
            .with_mana_cost(mana_cost.clone())
            .id();
        let held = scenario
            .add_spell_to_hand_from_oracle(P0, name, instant, text)
            .with_mana_cost(mana_cost)
            .id();
        scenario.with_mana_pool(P0, full_mana());
        let mut runner = scenario.build();
        assert!(
            runner.state().objects[&buried]
                .keywords
                .iter()
                .any(|kw| matches!(kw, Keyword::Flashback(FlashbackCost::NonMana(_)))),
            "{name}: expected a non-mana flashback cost, got {:?}",
            runner.state().objects[&buried].keywords
        );
        assert_not_castable(&mut runner, buried);

        assert!(offered(&runner, held), "{name}: castable from hand");
        let spell = runner.cast(held).x(x);
        let spell = if x > 0 {
            spell.target_player(P1)
        } else {
            spell
        };
        spell.resolve().assert_zone(&[held], Zone::Graveyard);
    }
}

/// CR 118.9: "the top three black cards" has no payment, so only the mana cost
/// casts Spinning Darkness.
#[test]
fn spinning_darkness_costs_its_mana() {
    for (mana, castable) in [
        (vec![], false),
        (
            units(&[(ManaType::Black, 2), (ManaType::Colorless, 4)]),
            true,
        ),
    ] {
        let mut scenario = scenario();
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let fodder: Vec<ObjectId> = (0..3)
            .map(|i| {
                scenario
                    .add_creature_to_graveyard(P0, &format!("Black Card {i}"), 1, 1)
                    .with_color(vec![ManaColor::Black])
                    .id()
            })
            .collect();
        let black = ManaCostShard::Black;
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Spinning Darkness", true, SPINNING_DARKNESS)
            .with_mana_cost(cost(4, &[black, black]))
            .id();
        scenario.with_mana_pool(P0, mana);
        let mut runner = scenario.build();
        assert!(!runner.state().objects[&spell].casting_options.is_empty());
        if !castable {
            assert_not_castable(&mut runner, spell);
            continue;
        }
        let outcome = runner.cast(spell).target_object(bears).resolve();
        outcome.assert_zone(&[spell, bears], Zone::Graveyard);
        outcome.assert_zone(&fodder, Zone::Graveyard);
        assert_eq!(outcome.state().players[0].mana_pool.total(), 0);
    }
}

/// CR 107.3a: the support table judges the printed `exile X`, not the announced
/// count, so an announced 0 still casts.
#[test]
fn an_announced_x_of_zero_still_pays_an_exile_cost() {
    for (cards, x) in [(0, 0), (2, 0), (2, 2)] {
        let mut scenario = scenario();
        let bears = scenario.add_creature(P1, "Craw Wurm", 6, 4).id();
        let fodder: Vec<ObjectId> = (0..cards)
            .map(|i| {
                scenario
                    .add_creature_to_graveyard(P0, &format!("Fodder {i}"), 1, 1)
                    .id()
            })
            .collect();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, "Chill Haunting", true, CHILL_HAUNTING)
            .with_mana_cost(cost(1, &[ManaCostShard::Black]))
            .id();
        scenario.with_mana_pool(P0, full_mana());
        let mut runner = scenario.build();
        let paid = &fodder[..x as usize];
        let outcome = runner
            .cast(spell)
            .x(x)
            .target_object(bears)
            .pay_cost_with(paid)
            .resolve();
        outcome.assert_zone(&[spell], Zone::Graveyard);
        outcome.assert_zone(paid, Zone::Exile);
        outcome.assert_zone(&fodder[x as usize..], Zone::Graveyard);
    }
}

/// CR 701.61a: forage as an additional cost and as a kicker cost. A regression
/// check: it passes without the support table too.
#[test]
fn forage_costs_still_work() {
    for (name, instant, text, mana_cost, pool) in [
        (
            "Feed the Cycle",
            true,
            FEED_THE_CYCLE,
            cost(1, &[ManaCostShard::Black]),
            units(&[(ManaType::Black, 1), (ManaType::Colorless, 1)]),
        ),
        (
            "Traverse Valley",
            false,
            TRAVERSE_VALLEY,
            cost(0, &[ManaCostShard::Green]),
            units(&[(ManaType::Green, 1)]),
        ),
    ] {
        let mut scenario = scenario();
        let bears = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        scenario.add_land_to_library_top(P0, "Darksteel Citadel");
        let fodder: Vec<ObjectId> = (0..3)
            .map(|i| {
                scenario
                    .add_creature_to_graveyard(P0, &format!("Fodder {i}"), 1, 1)
                    .id()
            })
            .collect();
        let spell = scenario
            .add_spell_to_hand_from_oracle(P0, name, instant, text)
            .with_mana_cost(mana_cost)
            .id();
        scenario.with_mana_pool(P0, pool);
        let mut runner = scenario.build();
        let cast = runner.cast(spell).accept_optional().pay_cost_with(&fodder);
        let cast = if instant {
            cast.target_object(bears)
        } else {
            cast
        };
        let outcome = cast.resolve();
        outcome.assert_zone(&[spell], Zone::Graveyard);
        outcome.assert_zone(&fodder, Zone::Exile);
    }
}

struct LandGrantBoard {
    runner: GameRunner,
    land_grant: ObjectId,
    /// The other cards in hand when Land Grant is announced.
    others: [ObjectId; 2],
    /// Counterspell in P1's hand; it costs nothing here.
    counter: ObjectId,
}

/// P0 holds Land Grant and two nonland cards (one of them Reach Through Mists),
/// with a Forest in the library under the card Mists would draw.
fn land_grant_board(taxed: bool, mana: Vec<ManaUnit>) -> (LandGrantBoard, ObjectId) {
    let mut scenario = scenario();
    scenario
        .add_land_to_library_top(P0, "Forest")
        .with_subtypes(vec!["Forest"]);
    let drawn = scenario.add_card_to_library_top(P0, "Runeclaw Bear");
    let land_grant = scenario
        .add_spell_to_hand_from_oracle(P0, "Land Grant", false, LAND_GRANT)
        .with_mana_cost(cost(1, &[ManaCostShard::Green]))
        .id();
    let mists = scenario
        .add_spell_to_hand_from_oracle(P0, "Reach Through Mists", true, REACH_THROUGH_MISTS)
        .with_mana_cost(cost(0, &[ManaCostShard::Blue]))
        .id();
    let bears = scenario
        .add_creature_to_hand(P0, "Grizzly Bears", 2, 2)
        .id();
    let counter = scenario
        .add_spell_to_hand_from_oracle(P1, "Counterspell", true, COUNTERSPELL)
        .with_mana_cost(cost(0, &[]))
        .id();
    if taxed {
        scenario.add_creature_from_oracle(P1, "Thalia, Guardian of Thraben", 2, 1, THALIA);
    }
    scenario.with_mana_pool(P0, mana);
    let board = LandGrantBoard {
        runner: scenario.build(),
        land_grant,
        others: [mists, bears],
        counter,
    };
    (board, drawn)
}

/// Whether P1 can read `card`, which is in P0's hand.
fn seen_by_opponent(runner: &GameRunner, card: ObjectId) -> bool {
    assert_eq!(zone(runner, card), Zone::Hand);
    let view = filter_state_for_viewer(runner.state(), P1);
    view.objects[&card].name == runner.state().objects[&card].name
}

/// CR 118.9 + CR 701.20a: the hand is revealed from announcement until the spell
/// leaves the stack.
#[test]
fn land_grant_shows_the_announcement_hand_until_it_leaves_the_stack() {
    let (mut board, _) = land_grant_board(false, vec![]);
    let others = board.others;
    assert!(others
        .iter()
        .all(|&card| !seen_by_opponent(&board.runner, card)));
    let commit = board
        .runner
        .cast(board.land_grant)
        .accept_optional()
        .search_first_legal()
        .commit();
    assert_eq!(commit.state().objects[&board.land_grant].zone, Zone::Stack);
    let view = filter_state_for_viewer(commit.state(), P1);
    for card in others {
        assert_eq!(
            view.objects[&card].name,
            commit.state().objects[&card].name,
            "revealed while Land Grant is on the stack"
        );
    }
    commit
        .resolve()
        .assert_zone(&[board.land_grant], Zone::Graveyard);
    assert!(others
        .iter()
        .all(|&card| !seen_by_opponent(&board.runner, card)));
}

/// CR 400.7 + CR 402.3: only the cards in hand at announcement are revealed.
#[test]
fn a_card_drawn_after_land_grant_stays_hidden() {
    let (mut board, drawn) = land_grant_board(false, units(&[(ManaType::Blue, 1)]));
    let [mists, bears] = board.others;
    board
        .runner
        .cast(board.land_grant)
        .accept_optional()
        .commit();
    board.runner.cast(mists).commit();
    board.runner.resolve_top();
    assert_eq!(zone(&board.runner, board.land_grant), Zone::Stack);
    assert!(!seen_by_opponent(&board.runner, drawn));
    assert!(seen_by_opponent(&board.runner, bears));
}

/// Announces Land Grant under Thalia and stops at the mana payment for the tax.
fn announce_taxed_land_grant(board: &mut LandGrantBoard) {
    let action = cast_action(&board.runner, board.land_grant, CastPaymentMode::Manual);
    board.runner.act(action).expect("announce Land Grant");
    if matches!(
        board.runner.state().waiting_for,
        WaitingFor::OptionalCostChoice { .. }
    ) {
        board
            .runner
            .act(GameAction::DecideOptionalCost { index: 0 })
            .expect("take the reveal cost");
    }
    assert!(
        matches!(
            board.runner.state().waiting_for,
            WaitingFor::ManaPayment { .. }
        ),
        "expected the mana payment, got {:?}",
        board.runner.state().waiting_for
    );
}

/// CR 701.20a + CR 734.1: the reveal ends when the spell leaves the stack, by
/// being countered or by the cast being cancelled.
#[test]
fn land_grant_reveal_ends_when_it_is_countered_or_cancelled() {
    let (mut board, _) = land_grant_board(false, vec![]);
    let [_, bears] = board.others;
    board
        .runner
        .cast(board.land_grant)
        .accept_optional()
        .commit();
    assert!(seen_by_opponent(&board.runner, bears));
    board
        .runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    board
        .runner
        .cast(board.counter)
        .target_object(board.land_grant)
        .commit();
    board.runner.resolve_top();
    assert_eq!(zone(&board.runner, board.land_grant), Zone::Graveyard);
    assert!(!seen_by_opponent(&board.runner, bears));

    let (mut board, _) = land_grant_board(true, units(&[(ManaType::Colorless, 1)]));
    let [_, bears] = board.others;
    announce_taxed_land_grant(&mut board);
    assert!(seen_by_opponent(&board.runner, bears));
    board
        .runner
        .act(GameAction::CancelCast)
        .expect("cancel the cast");
    assert_eq!(zone(&board.runner, board.land_grant), Zone::Hand);
    assert!(!seen_by_opponent(&board.runner, bears));
}

/// CR 118.9d + CR 601.2f: a tax is still owed beside the reveal.
#[test]
fn a_taxed_land_grant_still_reveals() {
    let (mut board, _) = land_grant_board(true, units(&[(ManaType::Colorless, 1)]));
    announce_taxed_land_grant(&mut board);
    for card in board.others {
        assert!(seen_by_opponent(&board.runner, card));
    }
    board
        .runner
        .act(GameAction::PassPriority)
        .expect("pay the tax");
    assert_eq!(zone(&board.runner, board.land_grant), Zone::Stack);
    assert_eq!(board.runner.state().players[0].mana_pool.total(), 0);
}
