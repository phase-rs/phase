//! CR 608.2g: a free cast capped by mana value ("you may cast it without
//! paying its mana cost if its mana value is N or less") happens while the
//! ability resolves, so the instructions after it see whether it was cast.

use engine::game::combat::AttackTarget;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::ObjectId;

use crate::support::shared_card_db;

const RYAN: &str = "Whenever Ryan attacks, exile cards from the top of your library until you exile a nonland card. You may cast the exiled card without paying its mana cost if it's a spell with mana value less than or equal to Ryan's power. Put the exiled cards not cast this way on the bottom of your library in a random order.";

/// Ryan Sinclair (2/2) attacks. From the top, the library holds a land the
/// loop exiles first, the printed `hit` card, and an unreached Island. With
/// `shrink`, Ryan is first given -5/-0 by a real Shrink.
fn ryan_attacks(hit: &str, shrink: bool) -> Option<(GameRunner, ObjectId, ObjectId, ObjectId)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let ryan = scenario
        .add_creature_from_oracle(P0, "Ryan Sinclair", 2, 2, RYAN)
        .with_mana_cost(ManaCost::Cost {
            generic: 2,
            shards: vec![ManaCostShard::Red],
        })
        .id();
    let hit = scenario.add_real_card(P0, hit, Zone::Library, db);
    let unreached = scenario.add_real_card(P0, "Island", Zone::Library, db);
    let miss = scenario.add_land_to_library_top(P0, "Forest").id();
    let shrink = shrink.then(|| {
        scenario.add_basic_land(P0, ManaColor::Green);
        scenario.add_real_card(P0, "Shrink", Zone::Hand, db)
    });
    let mut runner = scenario.build();
    assert_eq!(library(&runner), vec![miss, hit, unreached]);
    if let Some(shrink) = shrink {
        runner.cast(shrink).target_objects(&[ryan]).resolve();
        assert_eq!(runner.state().objects[&ryan].power, Some(-3));
    }
    runner.advance_to_combat();
    runner
        .declare_attackers(&[(ryan, AttackTarget::Player(P1))])
        .expect("Ryan attacks");
    runner.advance_until_stack_empty();
    Some((runner, unreached, hit, miss))
}

fn library(runner: &GameRunner) -> Vec<ObjectId> {
    runner.state().players[0].library.iter().copied().collect()
}

/// After the cleanup, the unreached card stays on top and exactly `bottom`
/// is under it.
fn assert_bottom(runner: &GameRunner, unreached: ObjectId, bottom: &[ObjectId]) {
    let library = library(runner);
    assert_eq!(library.first(), Some(&unreached));
    let mut actual = library[1..].to_vec();
    actual.sort_unstable();
    let mut expected = bottom.to_vec();
    expected.sort_unstable();
    assert_eq!(actual, expected);
}

fn assert_cast_offer(runner: &GameRunner) {
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "expected the cast offer, got {:?}",
        runner.state().waiting_for
    );
}

fn assert_no_offer(runner: &GameRunner) {
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "CR 608.2d: an impossible cast must not be offered, got {:?}",
        runner.state().waiting_for
    );
}

/// CR 608.2g + CR 608.2c: accepting casts Revitalize (mana value 2, Ryan's
/// power 2) while the trigger resolves, before the cleanup, so only the miss
/// goes to the bottom.
#[test]
fn ryan_sinclair_casts_an_accepted_hit_before_the_cleanup() {
    let Some((mut runner, unreached, hit, miss)) = ryan_attacks("Revitalize", false) else {
        return;
    };
    assert_cast_offer(&runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Ryan's cast");
    assert_eq!(
        runner.state().objects[&hit].zone,
        Zone::Stack,
        "the accepted hit is cast during the trigger's resolution"
    );
    assert!(
        runner.state().objects[&hit].casting_permissions.is_empty(),
        "no standing permission is left behind"
    );
    assert_eq!(library(&runner), vec![unreached, miss]);
}

/// CR 608.2c: declining leaves the hit uncast, so it goes to the bottom with
/// the miss.
#[test]
fn ryan_sinclair_bottoms_a_declined_hit() {
    let Some((mut runner, unreached, hit, miss)) = ryan_attacks("Revitalize", false) else {
        return;
    };
    assert_cast_offer(&runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline Ryan's cast");
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { .. }
    ));
    assert_bottom(&runner, unreached, &[hit, miss]);
}

/// CR 601.3 + CR 608.2d: Divination (mana value 3) is over Ryan's power 2, so
/// no cast is offered and it goes to the bottom with the miss.
#[test]
fn ryan_sinclair_offers_no_cast_for_a_hit_over_its_power() {
    let Some((runner, unreached, hit, miss)) = ryan_attacks("Divination", false) else {
        return;
    };
    assert_no_offer(&runner);
    assert_bottom(&runner, unreached, &[hit, miss]);
}

/// CR 107.1b: Shrink leaves Ryan at -3 power, so even Ornithopter (mana value
/// 0) is over the cap: no cast is offered and it is bottomed.
#[test]
fn ryan_sinclair_with_negative_power_offers_no_cast() {
    let Some((runner, unreached, hit, miss)) = ryan_attacks("Ornithopter", true) else {
        return;
    };
    assert_no_offer(&runner);
    assert_ne!(runner.state().objects[&hit].zone, Zone::Battlefield);
    assert_bottom(&runner, unreached, &[hit, miss]);
}

/// CR 608.2g: at power 2, Ornithopter (mana value 0) is still castable.
#[test]
fn ryan_sinclair_casts_a_zero_cost_hit_at_positive_power() {
    let Some((mut runner, unreached, hit, miss)) = ryan_attacks("Ornithopter", false) else {
        return;
    };
    assert_cast_offer(&runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Ryan's cast");
    assert_eq!(runner.state().objects[&hit].zone, Zone::Stack);
    assert_eq!(library(&runner), vec![unreached, miss]);
}

const RASHMI: &str = "Whenever you cast your first spell during each of your turns, exile the top card of target opponent's library and create a Treasure token. Then you may cast the exiled card without paying its mana cost if it's a spell with mana value less than the number of artifacts you control. If you don't cast it this way, you may cast it this turn.";

/// Rashmi and Ragavan with `artifacts` printed Ornithopters already in play.
/// P0 casts another Ornithopter from hand as its first spell, and Opt (mana
/// value 1) is the top card of P1's library. An Island is left for the
/// fallback's paid cast.
fn rashmi_trigger(artifacts: usize) -> Option<(GameRunner, ObjectId, ObjectId)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Rashmi and Ragavan", 2, 4, RASHMI)
        .with_mana_cost(ManaCost::Cost {
            generic: 1,
            shards: vec![
                ManaCostShard::Green,
                ManaCostShard::Blue,
                ManaCostShard::Red,
            ],
        });
    for _ in 0..artifacts {
        scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    }
    let island = scenario.add_real_card(P0, "Island", Zone::Battlefield, db);
    let first = scenario.add_real_card(P0, "Ornithopter", Zone::Hand, db);
    let opt = scenario.add_real_card(P1, "Opt", Zone::Library, db);
    let mut runner = scenario.build();
    runner.cast(first).commit();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&opt].zone, Zone::Exile);
    Some((runner, opt, island))
}

/// CR 608.2c: with the trigger's free cast not made, Opt is cast this turn
/// for its mana cost through the card's fallback permission.
fn cast_opt_from_exile_for_its_cost(runner: &mut GameRunner, opt: ObjectId, island: ObjectId) {
    assert!(
        !runner.state().objects[&opt].casting_permissions.is_empty(),
        "the not-cast fallback grants Opt's cast-this-turn permission"
    );
    runner
        .act(GameAction::ActivateAbility {
            source_id: island,
            ability_index: 0,
            payment_mode: engine::types::game_state::CastPaymentMode::Auto,
        })
        .expect("the Island taps for {U}");
    runner.cast(opt).commit();
    assert_eq!(runner.state().objects[&opt].zone, Zone::Stack);
    assert!(runner.state().objects[&island].tapped);
}

/// CR 608.2g: with one Ornithopter in play plus the Treasure, Opt's mana
/// value 1 is less than 2 artifacts, so accepting casts it during resolution.
#[test]
fn rashmi_and_ragavan_casts_an_accepted_card_during_resolution() {
    let Some((mut runner, opt, _)) = rashmi_trigger(1) else {
        return;
    };
    assert_cast_offer(&runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Rashmi's cast");
    assert_eq!(runner.state().objects[&opt].zone, Zone::Stack);
}

/// CR 608.2c: declining the legal free cast leaves Opt castable this turn,
/// and it is cast for {U}.
#[test]
fn rashmi_and_ragavan_casts_a_declined_card_later_for_its_cost() {
    let Some((mut runner, opt, island)) = rashmi_trigger(1) else {
        return;
    };
    assert_cast_offer(&runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: false })
        .expect("decline Rashmi's cast");
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&opt].zone, Zone::Exile);
    cast_opt_from_exile_for_its_cost(&mut runner, opt, island);
}

/// CR 601.3 + CR 608.2d: with only the Treasure, Opt's mana value 1 is not less
/// than 1 artifact. No free cast is offered, and the fallback still lets Opt be
/// cast for {U} this turn.
#[test]
fn rashmi_and_ragavan_offers_no_cast_at_the_cap_and_keeps_the_fallback() {
    let Some((mut runner, opt, island)) = rashmi_trigger(0) else {
        return;
    };
    assert_no_offer(&runner);
    assert_eq!(runner.state().objects[&opt].zone, Zone::Exile);
    cast_opt_from_exile_for_its_cost(&mut runner, opt, island);
}

const BESEECH: &str = "Bargain (You may sacrifice an artifact, enchantment, or token as you cast this spell.)\nSearch your library for a card, exile it face down, then shuffle. If this spell was bargained, you may cast the exiled card without paying its mana cost if that spell's mana value is 4 or less. Put the exiled card into your hand if it wasn't cast this way.";

/// Beseech the Mirror, bargained by sacrificing a printed Ornithopter, searches
/// a library holding only `found`.
fn beseech_finds(found: &str) -> Option<(GameRunner, ObjectId)> {
    let db = shared_card_db()?;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for _ in 0..4 {
        scenario.add_basic_land(P0, ManaColor::Black);
    }
    let ornithopter = scenario.add_real_card(P0, "Ornithopter", Zone::Battlefield, db);
    let found = scenario.add_real_card(P0, found, Zone::Library, db);
    let beseech = scenario
        .add_spell_to_hand(P0, "Beseech the Mirror", false)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![
                ManaCostShard::Black,
                ManaCostShard::Black,
                ManaCostShard::Black,
            ],
            generic: 1,
        })
        .from_oracle_text_with_keywords(&["bargain"], BESEECH)
        .id();
    let mut runner = scenario.build();
    runner
        .cast(beseech)
        .accept_optional()
        .sacrifice_with(&[ornithopter])
        .commit();
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&ornithopter].zone,
        Zone::Graveyard,
        "Beseech was bargained"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::SearchChoice { .. }),
        "expected the library search, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::SelectCards { cards: vec![found] })
        .expect("find the card");
    Some((runner, found))
}

/// CR 709.3a: Beck // Call off the stack has mana value 8 (both halves), but
/// only the half being cast is evaluated: Beck's mana value 2 is within
/// Beseech's cap, so the bargained free cast is offered and casts Beck.
#[test]
fn beseech_the_mirror_casts_the_cheap_half_of_a_split_card() {
    let Some((mut runner, found)) = beseech_finds("Beck") else {
        return;
    };
    assert_cast_offer(&runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Beseech's cast");
    // CR 709.3: the caster chooses which half to cast; Beck is the front half.
    if matches!(
        runner.state().waiting_for,
        WaitingFor::ModalFaceChoice { player: P0, .. }
    ) {
        runner
            .act(GameAction::ChooseModalFace { back_face: false })
            .expect("cast Beck");
    }
    assert_eq!(runner.state().objects[&found].zone, Zone::Stack);
    assert_eq!(runner.state().objects[&found].name, "Beck");
}

/// CR 601.3: Divination (mana value 3) is within Beseech's cap and is cast.
#[test]
fn beseech_the_mirror_casts_a_found_spell_within_its_cap() {
    let Some((mut runner, found)) = beseech_finds("Divination") else {
        return;
    };
    assert_cast_offer(&runner);
    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept Beseech's cast");
    assert_eq!(runner.state().objects[&found].zone, Zone::Stack);
}
