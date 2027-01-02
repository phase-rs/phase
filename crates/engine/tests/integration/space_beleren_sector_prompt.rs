//! Space Beleren P2: CR 704.5u sector-assignment prompt + handler (U3).
//!
//! One-player-per-pass, two-group/APNAP order, last-park-wins co-pending,
//! fail-closed validation (V1–V7). The prompt derives from the sculptor
//! reminder sentence + CR 704.5u + CR 101.4 APNAP + the 8/8 rulings
//! (non-controllers-then-controllers order).
//!
//! Oracle text (verbatim, MTGJSON 5.3.0+20261124):
//! - Space Beleren: "Space sculptor (Space Beleren divides the battlefield into alpha, beta, and gamma sectors. If a creature isn't assigned to a sector, its controller assigns it to one. Opponents assign first.)\n[+1]: Creatures in each sector can be blocked this turn only by creatures in the same sector.\n[\u{2212}1]: Put a +1/+1 counter on each creature in the sector of your choice.\n[\u{2212}5]: Destroy all creatures in the sector of your choice."
//! - Act of Treason: "Gain control of target creature until end of turn. Untap that creature. It gains haste until end of turn. (It can attack and {T} this turn.)"
//! - Clone: "You may have this creature enter as a copy of any creature on the battlefield."
//! - Cackling Counterpart: "Create a token that's a copy of target creature you control.
//!   Flashback {5}{U}{U} (You may cast this card from your graveyard for its flashback cost. Then exile it.)"
//! - Flicker: "Exile target nontoken permanent, then return it to the battlefield under its owner's control."
//! - Song of the Dryads: "Enchant permanent
//!   Enchanted permanent is a colorless Forest land."

use engine::database::CardDatabase;
use engine::game::engine::EngineError;
use engine::game::game_object::{PhaseOutCause, PhaseStatus};
use engine::game::object_reads::Reader;
use engine::game::sba;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::{create_object, move_to_zone};
use engine::types::ability::{
    AbilityCost, AbilityDefinition, AbilityKind, ChosenAttribute, Effect, QuantityExpr,
    TargetFilter, TargetRef,
};
use engine::types::actions::{GameAction, SectorAssignment};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::{CardId, ObjectId};
use engine::types::keywords::Keyword;
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::{Phase, TurnDirection};
use engine::types::player::PlayerId;
use engine::types::sector::Sector;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

fn db() -> &'static CardDatabase {
    shared_card_db().expect("these tests load real cards from the integration card data")
}

fn mana(colors: &[ManaType]) -> Vec<ManaUnit> {
    colors
        .iter()
        .map(|color| ManaUnit::new(*color, ObjectId(0), false, vec![]))
        .collect()
}

/// SBA-prompt entry: battlefield setup → `check_state_based_actions` →
/// the parked prompt, read from `waiting_for`.
fn drive_sba(runner: &mut GameRunner) {
    let mut events = Vec::new();
    sba::check_state_based_actions(runner.state_mut(), &mut events);
}

/// Unwrap the parked sector prompt into (player, offered creatures).
fn sector_prompt(runner: &GameRunner) -> (PlayerId, Vec<ObjectId>) {
    match runner.state().waiting_for.clone() {
        WaitingFor::SectorAssignment { player, creatures } => (player, creatures),
        other => panic!("expected SectorAssignment, got {other:?}"),
    }
}

/// One submission assigning every listed creature to `sector`.
fn assign_all(creatures: &[ObjectId], sector: Sector) -> GameAction {
    GameAction::AssignSectors {
        assignments: creatures
            .iter()
            .map(|&creature| SectorAssignment { creature, sector })
            .collect(),
    }
}

/// Answer every parked sector prompt with `sector` until none remains.
/// Returns the players prompted, in order.
fn drain_sector_prompts(runner: &mut GameRunner, sector: Sector) -> Vec<PlayerId> {
    let mut order = Vec::new();
    for _ in 0..16 {
        let (player, creatures) = match runner.state().waiting_for.clone() {
            WaitingFor::SectorAssignment { player, creatures } => (player, creatures),
            _ => break,
        };
        order.push(player);
        runner
            .act(assign_all(&creatures, sector))
            .expect("assigning all offered creatures must succeed");
    }
    order
}

/// (P0, P1) power/toughness read, for the copy-keeps-P/T siblings.
fn pt(runner: &GameRunner, id: ObjectId) -> (Option<i32>, Option<i32>) {
    let object = &runner.state().objects[&id];
    (
        object.power(Reader::Outside),
        object.toughness(Reader::Outside),
    )
}

/// Convert an existing battlefield creature into a Siege (battle.rs pattern).
fn make_into_siege(
    runner: &mut GameRunner,
    id: ObjectId,
    protector: PlayerId,
    printed_defense: u32,
) {
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.card_types.core_types.clear();
    obj.card_types.core_types.push(CoreType::Battle);
    obj.card_types.subtypes = vec!["Siege".to_string()];
    obj.base_card_types = obj.card_types.clone();
    obj.set_power(None);
    obj.set_toughness(None);
    obj.set_copiable_base_power(None);
    obj.set_copiable_base_toughness(None);
    obj.set_defense(Some(printed_defense));
    obj.base_defense = Some(printed_defense);
    obj.counters_mut(Reader::Outside)
        .insert(CounterType::Defense, printed_defense);
    obj.chosen_attributes
        .push(ChosenAttribute::Player(protector));
}

/// A battlefield creature token entering post-setup (M9): created directly
/// on the battlefield, then given creature types + P/T like `add_creature`.
fn battlefield_token(
    runner: &mut GameRunner,
    owner: PlayerId,
    name: &str,
    card_id: u64,
) -> ObjectId {
    let id = create_object(
        runner.state_mut(),
        CardId(card_id),
        owner,
        name.to_string(),
        Zone::Battlefield,
    );
    let obj = runner.state_mut().objects.get_mut(&id).unwrap();
    obj.is_token = true;
    obj.card_types.core_types = vec![CoreType::Creature];
    obj.base_card_types = obj.card_types.clone();
    obj.set_power(Some(2));
    obj.set_toughness(Some(2));
    id
}

// M1: two-group order in a 3-player mix — P0 controls the sculptor plus a
// bear, P1 (non-sculptor) holds two bears, P2 holds only a land. Opponents
// assign first: P1 is prompted before P0, P2 is never prompted.
#[test]
fn sector_prompt_order_three_player() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    let sculptor = scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor)
        .id();
    let bear0 = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let bear1a = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bear1b = scenario.add_creature(P1, "Silvercoat Lion", 2, 2).id();
    let land2 = scenario.add_basic_land(P2, ManaColor::Green);
    let mut runner = scenario.build();

    drive_sba(&mut runner);

    // First prompt: the non-sculptor with creatures, offering exactly theirs.
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P1, "opponents assign first");
    assert_eq!(
        offered,
        vec![bear1a, bear1b],
        "prompt offers exactly P1's creatures in ascending id order"
    );
    runner
        .act(assign_all(&offered, Sector::Alpha))
        .expect("P1 assigns");

    // Next pass: the sculptor controller, offering the sculptor too.
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P0);
    assert_eq!(offered, vec![sculptor.min(bear0), sculptor.max(bear0)]);
    runner
        .act(assign_all(&offered, Sector::Beta))
        .expect("P0 assigns");

    // Settled at Priority; P2 (land only) was never prompted.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {}",
        runner.waiting_for_kind()
    );
    let state = runner.state();
    assert_eq!(state.objects[&bear1a].sector, Some(Sector::Alpha));
    assert_eq!(state.objects[&bear1b].sector, Some(Sector::Alpha));
    assert_eq!(state.objects[&sculptor].sector, Some(Sector::Beta));
    assert_eq!(state.objects[&bear0].sector, Some(Sector::Beta));
    assert!(
        state.objects[&land2].sector.is_none(),
        "noncreature permanents are never offered"
    );
}

// M1 co-pending pin: legend parks first in the pass but the sector check is
// placed last, so `SectorAssignment` is the VISIBLE prompt (last-park-wins).
// Answering it drains the sector side then the legend re-parks.
#[test]
fn sector_prompt_co_pending_legend_visible_first() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sculptor = scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor)
        .id();
    // Two same-name legendaries: the legend rule AND the sector prompt both
    // want P0 this pass.
    let legend_a = scenario
        .add_creature(P0, "Thalia, Guardian of Thraben", 2, 1)
        .as_legendary()
        .id();
    let legend_b = scenario
        .add_creature(P0, "Thalia, Guardian of Thraben", 2, 1)
        .as_legendary()
        .id();
    let mut runner = scenario.build();

    drive_sba(&mut runner);

    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P0);
    assert_eq!(offered.len(), 3, "sculptor + both legends offered");
    assert!(offered.contains(&sculptor));
    assert!(offered.contains(&legend_a));
    assert!(offered.contains(&legend_b));
    runner
        .act(assign_all(&offered, Sector::Gamma))
        .expect("sector answer applies");

    // Sector side drained: the legend prompt re-parks.
    let WaitingFor::ChooseLegend {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "legend must re-park after the sector answer, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P0);
    assert_eq!(candidates.len(), 2);
    runner
        .act(GameAction::ChooseLegend { keep: legend_a })
        .expect("legend answer applies");

    // Settled: one legend remains, sectored; the loser left.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {}",
        runner.waiting_for_kind()
    );
    let state = runner.state();
    assert_eq!(state.objects[&legend_a].sector, Some(Sector::Gamma));
    assert_eq!(state.objects[&legend_a].zone, Zone::Battlefield);
    assert_eq!(state.objects[&legend_b].zone, Zone::Graveyard);
    assert_eq!(state.objects[&sculptor].sector, Some(Sector::Gamma));
}

// M1 battle twin: same last-park-wins pin against a co-pending
// `BattleProtectorChoice` (3 players for the multi-candidate branch).
#[test]
fn sector_prompt_co_pending_battle_visible_first() {
    let mut scenario = GameScenario::new_n_player(3, 11);
    scenario.at_phase(Phase::PreCombatMain);
    let sculptor = scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor)
        .id();
    let siege = scenario.add_creature(P0, "Contested Siege", 0, 0).id();
    let mut runner = scenario.build();
    // Controller == protector is illegal: the battle check parks.
    make_into_siege(&mut runner, siege, P0, 3);

    drive_sba(&mut runner);

    // Battle parked first, sector parked last: sector is visible.
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P0);
    assert_eq!(offered, vec![sculptor], "the Siege is not a creature");
    runner
        .act(assign_all(&offered, Sector::Alpha))
        .expect("sector answer applies");

    // Sector side drained: the battle prompt re-parks.
    let WaitingFor::BattleProtectorChoice {
        player,
        battle_id,
        candidates,
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "battle must re-park after the sector answer, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P0);
    assert_eq!(battle_id, siege);
    assert_eq!(candidates.len(), 2);
    runner
        .act(GameAction::ChooseBattleProtector { protector: P2 })
        .expect("battle answer applies");

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {}",
        runner.waiting_for_kind()
    );
    let state = runner.state();
    assert_eq!(state.objects[&sculptor].sector, Some(Sector::Alpha));
    assert_eq!(state.objects[&siege].protector(), Some(P2));
}

/// M2 fixture: 4 players, P0 holds the sculptor + a bear, P1/P2/P3 hold one
/// bear each, P3 is eliminated. Direction is set by the caller.
fn apnap_fixture(direction: TurnDirection) -> (GameRunner, ObjectId, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new_n_player(4, 21);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor);
    scenario.add_creature(P0, "Grizzly Bears", 2, 2);
    let bear1 = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bear2 = scenario.add_creature(P2, "Grizzly Bears", 2, 2).id();
    let bear3 = scenario.add_creature(P3, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    runner.state_mut().turn_direction = direction;
    runner
        .state_mut()
        .players
        .iter_mut()
        .find(|p| p.id == P3)
        .expect("P3 seat exists")
        .is_eliminated = true;
    (runner, bear1, bear2, bear3)
}

// M2: within-group APNAP from the active player under Reversed turn order,
// with the eliminated seat skipped. Active P0; reversed walk visits P2
// before P1, then the sculptor group (P0).
#[test]
fn sector_prompt_apnap_reversed_eliminated() {
    let (mut runner, bear1, bear2, bear3) = apnap_fixture(TurnDirection::Reversed);

    drive_sba(&mut runner);
    let order = drain_sector_prompts(&mut runner, Sector::Beta);

    assert_eq!(
        order,
        vec![P2, P1, P0],
        "reversed APNAP within the non-sculptor group, sculptor controller last"
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "all living players eventually prompted, got {}",
        runner.waiting_for_kind()
    );
    let state = runner.state();
    assert_eq!(state.objects[&bear1].sector, Some(Sector::Beta));
    assert_eq!(state.objects[&bear2].sector, Some(Sector::Beta));
    assert!(
        state.objects[&bear3].sector.is_none(),
        "the eliminated seat is never prompted"
    );
}

// M2 Normal twin: the same board under Normal turn order prompts P1, P2,
// then P0.
#[test]
fn sector_prompt_apnap_normal_eliminated() {
    let (mut runner, bear1, bear2, bear3) = apnap_fixture(TurnDirection::Normal);

    drive_sba(&mut runner);
    let order = drain_sector_prompts(&mut runner, Sector::Alpha);

    assert_eq!(order, vec![P1, P2, P0]);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {}",
        runner.waiting_for_kind()
    );
    let state = runner.state();
    assert_eq!(state.objects[&bear1].sector, Some(Sector::Alpha));
    assert_eq!(state.objects[&bear2].sector, Some(Sector::Alpha));
    assert!(
        state.objects[&bear3].sector.is_none(),
        "the eliminated seat is never prompted"
    );
}

// P2-F10b: phased-out creatures are not prompted (CR 702.26b "does not
// exist"); the phased-in twin is.
#[test]
fn sector_prompt_skips_phased_out_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sculptor = scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor)
        .id();
    let ghost = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let bear1 = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let mut runner = scenario.build();
    runner
        .state_mut()
        .objects
        .get_mut(&ghost)
        .unwrap()
        .phase_status = PhaseStatus::PhasedOut {
        cause: PhaseOutCause::Directly,
    };

    drive_sba(&mut runner);

    // Non-sculptor group first: only the phased-in bear is offered.
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P1);
    assert_eq!(offered, vec![bear1]);
    runner
        .act(assign_all(&offered, Sector::Alpha))
        .expect("P1 assigns");

    // Sculptor group: the sculptor is offered, the phased-out bear is not.
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P0);
    assert_eq!(offered, vec![sculptor]);
    runner
        .act(assign_all(&offered, Sector::Beta))
        .expect("P0 assigns");

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {}",
        runner.waiting_for_kind()
    );
    let state = runner.state();
    assert_eq!(state.objects[&bear1].sector, Some(Sector::Alpha));
    assert_eq!(state.objects[&sculptor].sector, Some(Sector::Beta));
    assert!(
        state.objects[&ghost].sector.is_none(),
        "the phased-out creature keeps no designation and was never offered"
    );
}

/// M3 fixture: P0 sculptor, P1 three bears, prompt parked for P1.
fn hostile_fixture() -> (GameRunner, ObjectId, Vec<ObjectId>) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sculptor = scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor)
        .id();
    let b1 = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let b2 = scenario.add_creature(P1, "Silvercoat Lion", 2, 2).id();
    let b3 = scenario.add_creature(P1, "Elite Vanguard", 2, 1).id();
    let mut runner = scenario.build();
    drive_sba(&mut runner);
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P1);
    assert_eq!(offered, vec![b1, b2, b3]);
    (runner, sculptor, offered)
}

/// Submit `action`, expect an `InvalidAction` naming `rule`, and prove the
/// prompt stayed put with the same offer (fail-closed).
fn expect_rejection(runner: &mut GameRunner, offered: &[ObjectId], rule: &str, action: GameAction) {
    match runner.act(action) {
        Err(EngineError::InvalidAction(msg)) => {
            assert!(msg.contains(rule), "expected {rule} rejection, got: {msg}");
        }
        other => panic!("expected {rule} rejection, got {other:?}"),
    }
    let (player, still) = sector_prompt(runner);
    assert_eq!(player, P1, "{rule}: prompt stays with the same player");
    assert_eq!(still, offered, "{rule}: prompt stays with the same offer");
}

// M3: one submission assigns all own creatures; each ends with exactly one
// sector. Answering drains to the next player's prompt.
#[test]
fn sector_assign_all_own_single_submission() {
    let (mut runner, sculptor, offered) = hostile_fixture();
    for id in offered.iter().chain(std::iter::once(&sculptor)) {
        assert!(
            runner.state().objects[id].sector.is_none(),
            "guard: pre-state all unassigned"
        );
    }

    runner
        .act(assign_all(&offered, Sector::Gamma))
        .expect("one submission assigns all own creatures");

    for id in &offered {
        assert_eq!(
            runner.state().objects[id].sector,
            Some(Sector::Gamma),
            "every own creature has exactly one sector"
        );
    }
    // The fixpoint drains to the sculptor controller next.
    let (player, next_offered) = sector_prompt(&runner);
    assert_eq!(player, P0);
    assert_eq!(next_offered, vec![sculptor]);
    runner
        .act(assign_all(&next_offered, Sector::Alpha))
        .expect("P0 assigns");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {}",
        runner.waiting_for_kind()
    );
}

// M3 hostile submissions: V1 (missing + extra), V2 (wrong set), V3
// (duplicate), V4 (left battlefield), V5 (not a creature), V6 (wrong
// controller), V7 (already assigned) — every one rejected with the prompt
// untouched. Plus the wrong-actor case through the dispatcher gate.
#[test]
fn sector_assignment_rejects_hostile_submissions() {
    // V1: missing one.
    {
        let (mut runner, _, offered) = hostile_fixture();
        expect_rejection(
            &mut runner,
            &offered,
            "V1",
            assign_all(&offered[..2], Sector::Alpha),
        );
    }
    // V1: one extra (opponent's sculptor).
    {
        let (mut runner, sculptor, offered) = hostile_fixture();
        let mut extra = offered.clone();
        extra.push(sculptor);
        expect_rejection(
            &mut runner,
            &offered,
            "V1",
            assign_all(&extra, Sector::Alpha),
        );
    }
    // V2: same length, wrong set (sculptor swapped in).
    {
        let (mut runner, sculptor, offered) = hostile_fixture();
        let wrong = vec![offered[0], offered[1], sculptor];
        expect_rejection(
            &mut runner,
            &offered,
            "V2",
            assign_all(&wrong, Sector::Alpha),
        );
    }
    // V3: duplicate id.
    {
        let (mut runner, _, offered) = hostile_fixture();
        let duped = vec![offered[0], offered[0], offered[1]];
        expect_rejection(
            &mut runner,
            &offered,
            "V3",
            assign_all(&duped, Sector::Alpha),
        );
    }
    // V4: one offered creature left the battlefield under the parked prompt.
    {
        let (mut runner, _, offered) = hostile_fixture();
        let mut events = Vec::new();
        move_to_zone(runner.state_mut(), offered[2], Zone::Graveyard, &mut events);
        assert_eq!(
            runner.state().objects[&offered[2]].zone,
            Zone::Graveyard,
            "guard: the creature really left"
        );
        expect_rejection(
            &mut runner,
            &offered,
            "V4",
            assign_all(&offered, Sector::Alpha),
        );
    }
    // V5: one offered creature stopped being a creature under the prompt.
    {
        let (mut runner, _, offered) = hostile_fixture();
        let obj = runner.state_mut().objects.get_mut(&offered[2]).unwrap();
        obj.card_types.core_types = vec![CoreType::Artifact];
        obj.base_card_types.core_types = vec![CoreType::Artifact];
        expect_rejection(
            &mut runner,
            &offered,
            "V5",
            assign_all(&offered, Sector::Alpha),
        );
    }
    // V6: one offered creature changed controller under the prompt.
    {
        let (mut runner, _, offered) = hostile_fixture();
        runner
            .state_mut()
            .objects
            .get_mut(&offered[2])
            .unwrap()
            .controller = P0;
        expect_rejection(
            &mut runner,
            &offered,
            "V6",
            assign_all(&offered, Sector::Alpha),
        );
    }
    // V7: one offered creature was assigned under the prompt.
    {
        let (mut runner, _, offered) = hostile_fixture();
        runner
            .state_mut()
            .objects
            .get_mut(&offered[2])
            .unwrap()
            .sector = Some(Sector::Beta);
        expect_rejection(
            &mut runner,
            &offered,
            "V7",
            assign_all(&offered, Sector::Alpha),
        );
    }
    // Hostile actor: P0 submits P1's valid answer through the engine entry
    // directly (`runner.act` derives the actor from state and cannot express
    // this). The dispatcher actor gate rejects with `WrongPlayer`.
    {
        let (mut runner, _, offered) = hostile_fixture();
        let valid = assign_all(&offered, Sector::Alpha);
        match engine::game::engine::apply(runner.state_mut(), P0, valid) {
            Err(EngineError::WrongPlayer) => {}
            other => panic!("expected WrongPlayer, got {other:?}"),
        }
        let (player, still) = sector_prompt(&runner);
        assert_eq!(player, P1, "actor-gate: prompt stays");
        assert_eq!(still, offered, "actor-gate: same offer");
        // The prompt is intact: the authorized player still answers.
        runner
            .act(assign_all(&offered, Sector::Alpha))
            .expect("P1 answers after the rejected spoof");
    }
}

// M4: control change keeps the sector (Act of Treason) — no reset, no
// re-prompt. The zone-change twin is M12 (blink clears).
#[test]
fn sector_kept_on_control_change() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor);
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let treason = scenario.add_real_card(P0, "Act of Treason", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Red, ManaType::Red, ManaType::Red]));
    let mut runner = scenario.build();

    // Assign both sides through the prompt first.
    drive_sba(&mut runner);
    assert_eq!(
        drain_sector_prompts(&mut runner, Sector::Alpha),
        vec![P1, P0]
    );
    assert_eq!(
        runner.state().objects[&bear].sector,
        Some(Sector::Alpha),
        "guard: sector Some pre-change"
    );

    runner.cast(treason).target_object(bear).resolve();
    runner.advance_until_stack_empty();

    let state = runner.state();
    assert_eq!(
        state.objects[&bear].controller, P0,
        "reach-guard: treason stole the bear"
    );
    assert_eq!(
        state.objects[&bear].sector,
        Some(Sector::Alpha),
        "control change keeps the sector"
    );

    drive_sba(&mut runner);
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::SectorAssignment { .. }
        ),
        "no re-prompt after a control change, got {}",
        runner.waiting_for_kind()
    );
}

// M9: tokens and late-entered creatures are assigned on the next SBA pass.
#[test]
fn token_and_late_entry_assigned() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor);
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    let mut runner = scenario.build();

    drive_sba(&mut runner);
    assert_eq!(
        drain_sector_prompts(&mut runner, Sector::Alpha),
        vec![P1, P0]
    );
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "guard: settled before the late entries"
    );

    // Two tokens (P0) plus a late-entering nontoken (P1), all post-settle.
    let token1 = battlefield_token(&mut runner, P0, "Goblin Token", 9001);
    let token2 = battlefield_token(&mut runner, P0, "Goblin Token", 9002);
    let late = create_object(
        runner.state_mut(),
        CardId(9003),
        P1,
        "Grizzly Bears".to_string(),
        Zone::Battlefield,
    );
    let obj = runner.state_mut().objects.get_mut(&late).unwrap();
    obj.card_types.core_types = vec![CoreType::Creature];
    obj.base_card_types = obj.card_types.clone();
    obj.set_power(Some(2));
    obj.set_toughness(Some(2));
    for id in [token1, token2, late] {
        assert!(
            runner.state().objects[&id].sector.is_none(),
            "guard: late entry unassigned before the pass"
        );
    }

    drive_sba(&mut runner);

    // Non-sculptor group first: the late entry.
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P1);
    assert_eq!(offered, vec![late]);
    runner
        .act(assign_all(&offered, Sector::Beta))
        .expect("late entry assigns");

    // Then both tokens in one submission.
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P0);
    assert_eq!(offered, vec![token1, token2]);
    runner
        .act(assign_all(&offered, Sector::Gamma))
        .expect("two tokens, one submission");

    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "got {}",
        runner.waiting_for_kind()
    );
    let state = runner.state();
    assert_eq!(state.objects[&token1].sector, Some(Sector::Gamma));
    assert_eq!(state.objects[&token2].sector, Some(Sector::Gamma));
    assert_eq!(state.objects[&late].sector, Some(Sector::Beta));
}

/// Cast `clone` from P0's hand and drive its ETB copy flow, copying `victim`
/// (P1 production-Clone pattern).
fn clone_entering_copy_of(runner: &mut GameRunner, clone: ObjectId, victim: ObjectId) {
    let card_id = runner.state().objects[&clone].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: clone,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("casting Clone must succeed");
    runner.advance_until_stack_empty();
    let WaitingFor::ReplacementChoice { player, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "Clone entry must pause for the copy replacement, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P0);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("accepting the copy replacement must succeed");
    let mut saw_copy_target = false;
    for _ in 0..16 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OptionalEffectChoice { player, .. } => {
                assert_eq!(player, P0);
                runner
                    .act(GameAction::DecideOptionalEffect { accept: true })
                    .expect("accepting the copy must succeed");
            }
            WaitingFor::CopyTargetChoice {
                player,
                valid_targets,
                ..
            } => {
                assert_eq!(player, P0);
                assert!(
                    valid_targets.contains(&victim),
                    "the copy choice must offer the sectored creature, got {valid_targets:?}"
                );
                saw_copy_target = true;
                runner
                    .act(GameAction::ChooseTarget {
                        target: Some(TargetRef::Object(victim)),
                    })
                    .expect("copying the sectored creature must succeed");
                break;
            }
            _ => panic!(
                "unexpected prompt while Clone enters: {}",
                runner.waiting_for_kind()
            ),
        }
    }
    assert!(saw_copy_target, "Clone must prompt for its copy target");
    runner.advance_until_stack_empty();
}

// M11: a copy ETB gets a fresh assignment (CR 707.2 — the sector is not
// copiable); the original keeps its sector. P/T (copiable) comes across.
#[test]
fn copy_enters_unassigned() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sculptor = scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, db());
    let counterpart = scenario.add_real_card(P0, "Cackling Counterpart", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Blue; 8]));
    let mut runner = scenario.build();
    // Pre-assign the incumbents; the copies arrive fresh.
    runner
        .state_mut()
        .objects
        .get_mut(&sculptor)
        .unwrap()
        .sector = Some(Sector::Beta);
    runner.state_mut().objects.get_mut(&bear).unwrap().sector = Some(Sector::Alpha);

    clone_entering_copy_of(&mut runner, clone, bear);

    let state = runner.state();
    assert_eq!(state.objects[&clone].zone, Zone::Battlefield);
    assert_eq!(
        state.objects[&clone].name, "Grizzly Bears",
        "reach-guard: Clone entered copying the sectored creature"
    );
    assert_eq!(
        pt(&runner, clone),
        (Some(2), Some(2)),
        "copiable P/T comes across, but not the sector"
    );
    assert!(
        state.objects[&clone].sector.is_none(),
        "copy None at entry (CR 707.2)"
    );
    assert_eq!(
        state.objects[&bear].sector,
        Some(Sector::Alpha),
        "guard: original still Alpha"
    );

    // Assignable to any sector.
    drive_sba(&mut runner);
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P0);
    assert_eq!(offered, vec![clone]);
    runner
        .act(assign_all(&offered, Sector::Gamma))
        .expect("copy assigns");
    assert_eq!(runner.state().objects[&clone].sector, Some(Sector::Gamma));

    // Token-copy sibling: Cackling Counterpart on the sectored bear.
    runner.cast(counterpart).target_object(bear).resolve();
    runner.advance_until_stack_empty();
    let token = runner
        .state()
        .objects
        .iter()
        .find(|(_, obj)| obj.is_token && obj.zone == Zone::Battlefield)
        .map(|(id, _)| *id)
        .expect("a token copy entered");
    assert_eq!(runner.state().objects[&token].name, "Grizzly Bears");
    assert_eq!(pt(&runner, token), (Some(2), Some(2)));
    assert!(
        runner.state().objects[&token].sector.is_none(),
        "token copy enters unassigned"
    );
    drive_sba(&mut runner);
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P0);
    assert_eq!(offered, vec![token]);
    runner
        .act(assign_all(&offered, Sector::Alpha))
        .expect("token copy assigns");
    assert_eq!(runner.state().objects[&token].sector, Some(Sector::Alpha));
}

// M12: zone change clears the sector (Flicker) — the control-change twin is
// M4 (kept). The pair proves reset placement.
#[test]
fn blink_clears_sector() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor);
    let bear = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let flicker = scenario.add_real_card(P0, "Flicker", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::White, ManaType::White]));
    let mut runner = scenario.build();

    drive_sba(&mut runner);
    assert_eq!(
        drain_sector_prompts(&mut runner, Sector::Alpha),
        vec![P1, P0]
    );
    assert_eq!(
        runner.state().objects[&bear].sector,
        Some(Sector::Alpha),
        "guard: Some before blink"
    );

    runner.cast(flicker).target_object(bear).resolve();
    runner.advance_until_stack_empty();

    // The returned permanent is a new object: no designation (CR 400.7).
    let returned = runner
        .state()
        .objects
        .iter()
        .find(|(_, obj)| obj.name == "Grizzly Bears" && obj.zone == Zone::Battlefield)
        .map(|(id, _)| *id)
        .expect("the blinked bear returned");
    assert!(
        runner.state().objects[&returned].sector.is_none(),
        "None after return"
    );

    // ... and it is re-prompted.
    drive_sba(&mut runner);
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P1);
    assert_eq!(offered, vec![returned]);
    runner
        .act(assign_all(&offered, Sector::Beta))
        .expect("returned bear re-assigns");
    assert_eq!(runner.state().objects[&returned].sector, Some(Sector::Beta));
}

// M18: a sectored creature that stops being a creature (Song of the Dryads)
// keeps its sector and is not re-prompted. The wipe still clears it in-test
// (CR 702.158b all-permanents scope).
#[test]
fn sector_kept_when_stops_being_creature() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sculptor = scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor)
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let song = scenario.add_real_card(P0, "Song of the Dryads", Zone::Hand, db());
    scenario.with_mana_pool(P0, mana(&[ManaType::Green; 4]));
    let mut runner = scenario.build();

    drive_sba(&mut runner);
    assert_eq!(drain_sector_prompts(&mut runner, Sector::Alpha), vec![P0]);
    assert_eq!(
        runner.state().objects[&bear].sector,
        Some(Sector::Alpha),
        "guard: sector Some pre-change"
    );

    runner.cast(song).target_object(bear).resolve();
    runner.advance_until_stack_empty();

    let object = &runner.state().objects[&bear];
    assert_eq!(object.card_types.core_types, vec![CoreType::Land]);
    assert!(
        !object.card_types.core_types.contains(&CoreType::Creature),
        "creature-type gone"
    );
    assert_eq!(
        object.sector,
        Some(Sector::Alpha),
        "sector kept when it stops being a creature"
    );

    drive_sba(&mut runner);
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::SectorAssignment { .. }
        ),
        "no re-prompt for a noncreature, got {}",
        runner.waiting_for_kind()
    );

    // In-test wipe: removing the sculptor clears the land's designation too.
    let mut events = Vec::new();
    move_to_zone(runner.state_mut(), sculptor, Zone::Graveyard, &mut events);
    drive_sba(&mut runner);
    assert!(
        runner.state().objects[&bear].sector.is_none(),
        "wipe scope is all permanents (CR 702.158b)"
    );
}

// M19: multi-authority — two sculptors (own + opponent's), a mid-turn
// control change, and a copy ETB. Every creature ends with exactly one
// sector; the stolen creature keeps its designation; the clone is freshly
// assigned.
#[test]
fn sector_two_sculptors_control_change_copy() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let sculptor0 = scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor)
        .id();
    let bear0 = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let bear1 = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let treason = scenario.add_real_card(P0, "Act of Treason", Zone::Hand, db());
    let clone = scenario.add_real_card(P0, "Clone", Zone::Hand, db());
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Red,
            ManaType::Red,
            ManaType::Red,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
            ManaType::Blue,
        ]),
    );
    let mut runner = scenario.build();

    // Round 1 with one sculptor: P1 (non-sculptor) then P0.
    drive_sba(&mut runner);
    assert_eq!(
        drain_sector_prompts(&mut runner, Sector::Alpha),
        vec![P1, P0]
    );
    assert_eq!(runner.state().objects[&bear1].sector, Some(Sector::Alpha));
    assert_eq!(
        runner.state().objects[&sculptor0].sector,
        Some(Sector::Alpha)
    );
    assert_eq!(runner.state().objects[&bear0].sector, Some(Sector::Alpha));

    // The second sculptor enters for P1: no existing assignment changes
    // (single-sector ruling — entry grants no designation).
    let sculptor1 = create_object(
        runner.state_mut(),
        CardId(9101),
        P1,
        "Space Beleren".to_string(),
        Zone::Battlefield,
    );
    let obj = runner.state_mut().objects.get_mut(&sculptor1).unwrap();
    obj.card_types.core_types = vec![CoreType::Creature];
    obj.base_card_types = obj.card_types.clone();
    obj.set_power(Some(2));
    obj.set_toughness(Some(2));
    obj.keywords.push(Keyword::SpaceSculptor);
    assert_eq!(runner.state().objects[&bear1].sector, Some(Sector::Alpha));
    assert_eq!(
        runner.state().objects[&sculptor0].sector,
        Some(Sector::Alpha)
    );
    assert_eq!(runner.state().objects[&bear0].sector, Some(Sector::Alpha));

    // Only the newcomer is prompted (P1 now a sculptor controller).
    drive_sba(&mut runner);
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P1);
    assert_eq!(offered, vec![sculptor1]);
    runner
        .act(assign_all(&offered, Sector::Beta))
        .expect("new sculptor assigns");

    // Treason mid-turn: the stolen bear keeps Alpha.
    runner.cast(treason).target_object(bear1).resolve();
    runner.advance_until_stack_empty();
    assert_eq!(runner.state().objects[&bear1].controller, P0);
    assert_eq!(
        runner.state().objects[&bear1].sector,
        Some(Sector::Alpha),
        "treasoned creature keeps its designation"
    );

    // Clone ETB copying bear0: fresh assignment through the prompt.
    clone_entering_copy_of(&mut runner, clone, bear0);
    assert_eq!(pt(&runner, clone), (Some(2), Some(2)));
    assert!(
        runner.state().objects[&clone].sector.is_none(),
        "clone None at entry"
    );
    drive_sba(&mut runner);
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P0);
    assert_eq!(offered, vec![clone]);
    runner
        .act(assign_all(&offered, Sector::Gamma))
        .expect("clone assigns");

    // Final inventory: each creature exactly one sector.
    let state = runner.state();
    for id in [sculptor0, bear0, bear1, sculptor1, clone] {
        assert!(
            state.objects[&id].sector.is_some(),
            "{id:?} has exactly one sector"
        );
    }
    assert_eq!(state.objects[&bear1].sector, Some(Sector::Alpha));
    assert_eq!(state.objects[&clone].sector, Some(Sector::Gamma));
}

/// P2-F10a fixture: a planeswalker-sculptor with `loyalty` loyalty plus one
/// unassigned bear per side.
fn loyalty_fixture(loyalty: u32) -> (GameRunner, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let walker = scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor)
        .as_planeswalker_with_loyalty("Beleren", loyalty)
        .id();
    scenario.add_creature(P0, "Grizzly Bears", 2, 2);
    scenario.add_creature(P1, "Grizzly Bears", 2, 2);
    (scenario.build(), walker)
}

// P2-F10a: mid-pass loyalty-zero suppresses the prompt (order-coupling B3) —
// `check_zero_loyalty` runs before the assignment check and flips
// live→dead mid-pass.
#[test]
fn sector_prompt_suppressed_after_midpass_loyalty_zero() {
    let (mut runner, walker) = loyalty_fixture(0);
    drive_sba(&mut runner);
    assert_eq!(
        runner.state().objects[&walker].zone,
        Zone::Graveyard,
        "reach-guard: zero loyalty killed the sculptor mid-pass"
    );
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::SectorAssignment { .. }
        ),
        "no prompt once liveness flips dead, got {}",
        runner.waiting_for_kind()
    );

    // Guard twin: loyalty 1 keeps the sculptor live and the prompt parks.
    let (mut runner, walker) = loyalty_fixture(1);
    drive_sba(&mut runner);
    assert_eq!(
        runner.state().objects[&walker].zone,
        Zone::Battlefield,
        "guard: the sculptor survives at loyalty 1"
    );
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P1, "opponents assign first");
    assert_eq!(offered.len(), 1);
}

/// A synthetic −1 loyalty ability (draw on resolve): only its source matters
/// here — a sculptor-source ability on the stack — not its effect.
fn minus_loyalty_ability() -> AbilityDefinition {
    AbilityDefinition::new(
        AbilityKind::Activated,
        Effect::Draw {
            count: QuantityExpr::Fixed { value: 1 },
            target: TargetFilter::Controller,
        },
    )
    .cost(AbilityCost::Loyalty { amount: -1 })
    .sorcery_speed()
}

const RAISE_THE_ALARM: &str = "Create two 1/1 white Soldier creature tokens.";

/// {1}{B}{B} (Downfall) plus {1}{W} (Alarm) for P1, all in one pool.
fn removal_and_tokens_mana(scenario: &mut GameScenario, player: PlayerId) {
    scenario.with_mana_pool(
        player,
        vec![
            ManaType::Black,
            ManaType::Black,
            ManaType::White,
            ManaType::Colorless,
            ManaType::Colorless,
        ]
        .into_iter()
        .map(|color| ManaUnit::new(color, ObjectId(0), false, vec![]))
        .collect(),
    );
}

// F1: a sculptor-source ability on the stack retains existing designations
// (CR 702.158b) but assigns no new ones (CR 704.5u needs a battlefield
// permanent). Public path throughout: activate a loyalty ability, destroy
// Space Beleren in response, then resolve Raise the Alarm before the loyalty
// ability resolves. Pre-fix the token entry parks a SectorAssignment prompt
// that sectors (and would feed) the new Soldiers.
#[test]
fn sector_assignment_needs_battlefield_sculptor_despite_stack_ability() {
    let database = db();
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let beleren = scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor)
        .as_planeswalker_with_loyalty("Beleren", 5)
        .with_ability_definition(minus_loyalty_ability())
        .id();
    let bear = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let downfall = scenario.add_real_card(P1, "Hero's Downfall", Zone::Hand, database);
    let alarm = scenario
        .add_spell_to_hand_from_oracle(P1, "Raise the Alarm", true, RAISE_THE_ALARM)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::White],
            generic: 1,
        })
        .id();
    removal_and_tokens_mana(&mut scenario, P1);
    // Draw padding: the loyalty ability draws on resolution, and an empty
    // library would end P0's game (CR 704.5b) before the settle assertions.
    scenario.add_card_to_library_top(P0, "Padding");
    let mut runner = scenario.build();

    // Settle pre-existing designations: P0 sectors everything Alpha.
    drive_sba(&mut runner);
    assert_eq!(
        drain_sector_prompts(&mut runner, Sector::Alpha),
        vec![P0],
        "only P0 holds creatures to sector"
    );
    assert_eq!(runner.state().objects[&bear].sector, Some(Sector::Alpha));

    // Public loyalty activation; the ability stays on the stack below.
    runner
        .act(GameAction::ActivateAbility {
            source_id: beleren,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the loyalty ability");
    assert_eq!(
        runner
            .state()
            .loyalty_abilities_activated_this_turn
            .get(&P0)
            .copied(),
        Some(1),
        "reach guard: the loyalty activation happened"
    );
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player } if player == P0
        ),
        "P0 retains priority after its own activation, got {}",
        runner.waiting_for_kind()
    );

    // P1 destroys Beleren in response; the round of passes resolves Downfall.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    runner.cast(downfall).target_object(beleren).commit();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes over Downfall");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes over Downfall");
    assert_eq!(
        runner.state().objects[&beleren].zone,
        Zone::Graveyard,
        "Downfall resolved"
    );
    // Retention half: the bear keeps Alpha while the sculptor-source ability
    // remains on the stack.
    assert_eq!(
        runner.state().objects[&bear].sector,
        Some(Sector::Alpha),
        "CR 702.158b: designations survive while the sculptor-source ability remains"
    );
    // Assignment half: no prompt without a battlefield sculptor.
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "no sector prompt without a battlefield sculptor, got {}",
        runner.waiting_for_kind()
    );

    // P1's Alarm resolves next: P0 passes, P1 casts, then the round of
    // passes resolves it.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    runner.cast(alarm).commit();
    runner
        .act(GameAction::PassPriority)
        .expect("P1 passes over Alarm");
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes over Alarm");
    let soldiers: Vec<ObjectId> = runner
        .state()
        .objects
        .iter()
        .filter(|(_, obj)| obj.is_token && obj.zone == Zone::Battlefield)
        .map(|(id, _)| *id)
        .collect();
    assert_eq!(soldiers.len(), 2, "Raise the Alarm made two Soldiers");
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "new tokens enter without sectors and no prompt parks, got {}",
        runner.waiting_for_kind()
    );
    for soldier in &soldiers {
        let token = &runner.state().objects[soldier];
        assert_eq!(token.controller, P1, "P1 cast the Alarm");
        assert!(
            token.sector.is_none(),
            "a new Soldier enters without a sector while no sculptor is on the battlefield"
        );
    }
    assert_eq!(
        runner.state().objects[&bear].sector,
        Some(Sector::Alpha),
        "pre-existing designations still survive"
    );

    // Settle the stack; the loyalty ability resolves without touching sectors.
    for _ in 0..64 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("settle the stack");
    }
    assert!(
        runner.state().stack.is_empty(),
        "the loyalty ability resolved, stack: {:?}",
        runner.state().stack.len()
    );
    for soldier in &soldiers {
        assert!(
            runner.state().objects[soldier].sector.is_none(),
            "settled: Soldiers stay sectorless"
        );
    }
}

/// F3 (review round 2): a departed Sculptor copy keeps its sectors through
/// its pending ability. P0 copies Space Beleren with Clever Impersonator,
/// keeps the copy, and activates its sector-counter loyalty ability. P1
/// flashes in Venser, Shaper Savant, assigns it to the chosen sector, and
/// returns the copy to hand. Per CR 702.158b the designations survive while
/// the Sculptor ability is still controlled, so the printed sequence puts
/// the counter on Venser — pre-fix the wipe cleared Venser's sector first.
const SPACE_BELEREN_ORACLE: &str = "Space sculptor (Space Beleren divides the battlefield into alpha, beta, and gamma sectors. If a creature isn't assigned to a sector, its controller assigns it to one. Opponents assign first.)\n[+1]: Creatures in each sector can be blocked this turn only by creatures in the same sector.\n[\u{2212}1]: Put a +1/+1 counter on each creature in the sector of your choice.\n[\u{2212}5]: Destroy all creatures in the sector of your choice.";
const CLEVER_IMPERSONATOR_ORACLE: &str =
    "You may have this creature enter as a copy of any nonland permanent on the battlefield.";
const VENSER_ORACLE: &str = "Flash\nWhen Venser, Shaper Savant enters, return target spell or permanent to its owner's hand.";

#[test]
fn departed_sculptor_copy_keeps_sectors_for_pending_loyalty() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let beleren = scenario
        .add_planeswalker_from_oracle(P0, "Space Beleren", "Beleren", 3, SPACE_BELEREN_ORACLE)
        .as_planeswalker_with_loyalty("Beleren", 3)
        .as_legendary()
        .id();
    let imposter = scenario
        .add_creature_to_hand_from_oracle(
            P0,
            "Clever Impersonator",
            0,
            0,
            CLEVER_IMPERSONATOR_ORACLE,
        )
        .id();
    let venser = scenario
        .add_creature_to_hand_from_oracle(P1, "Venser, Shaper Savant", 2, 2, VENSER_ORACLE)
        .id();
    scenario.with_mana_pool(
        P0,
        mana(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
        ]),
    );
    scenario.with_mana_pool(
        P1,
        mana(&[
            ManaType::Colorless,
            ManaType::Colorless,
            ManaType::Blue,
            ManaType::Blue,
        ]),
    );
    let mut runner = scenario.build();

    // No creatures yet: no sector prompt parks.
    drive_sba(&mut runner);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "guard: no sector prompt without creatures, got {}",
        runner.waiting_for_kind()
    );

    // P0 casts the Impersonator and copies Beleren.
    let card_id = runner.state().objects[&imposter].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: imposter,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cast Clever Impersonator");
    runner.advance_until_stack_empty();
    let WaitingFor::ReplacementChoice { candidates, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "Impersonator must offer its copy replacement, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(candidates.len(), 2);
    runner
        .act(GameAction::ChooseReplacement { index: 0 })
        .expect("copy Beleren");
    let WaitingFor::CopyTargetChoice { valid_targets, .. } = runner.state().waiting_for.clone()
    else {
        panic!(
            "Impersonator must offer a copy target, got {}",
            runner.waiting_for_kind()
        );
    };
    assert!(valid_targets.contains(&beleren));
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Object(beleren)),
        })
        .expect("copy Space Beleren");

    // Legend rule: two Belerens — keep the copy.
    let WaitingFor::ChooseLegend {
        player, candidates, ..
    } = runner.state().waiting_for.clone()
    else {
        panic!(
            "legend must park on the copy's entry, got {}",
            runner.waiting_for_kind()
        );
    };
    assert_eq!(player, P0);
    assert_eq!(candidates.len(), 2);
    runner
        .act(GameAction::ChooseLegend { keep: imposter })
        .expect("keep the copy");
    assert_eq!(
        runner.state().objects[&imposter].name,
        "Space Beleren",
        "the kept copy is Beleren"
    );
    assert!(
        runner.state().objects[&imposter].has_keyword(&Keyword::SpaceSculptor),
        "the copy has space sculptor"
    );

    // Activate the copy's sector-counter loyalty ability and choose Alpha.
    let minus_one = runner.state().objects[&imposter]
        .abilities
        .iter()
        .position(|def| {
            format!("{def:?}").contains("Counter") && format!("{def:?}").contains("sector")
        })
        .expect("the copy has Beleren's sector-counter loyalty ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: imposter,
            ability_index: minus_one,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("activate the copy's sector-counter ability");
    // P0 passes; P1 flashes Venser in response to the loyalty ability.
    runner
        .act(GameAction::PassPriority)
        .expect("P0 passes to P1");
    let venser_card = runner.state().objects[&venser].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: venser,
            card_id: venser_card,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("P1 flashes Venser in response");
    // Let Venser resolve while the loyalty stays below it.
    for _ in 0..16 {
        if !runner.state().stack.iter().any(|e| e.source_id == venser) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass toward Venser resolution");
    }
    assert_eq!(
        runner.state().objects[&venser].zone,
        Zone::Battlefield,
        "Venser resolved under the loyalty ability"
    );
    // Venser's entry parks its sector assignment: put it in Alpha, the
    // sector the loyalty ability will name.
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P1, "Venser assigns under P1");
    assert_eq!(offered, vec![venser]);
    runner
        .act(assign_all(&offered, Sector::Alpha))
        .expect("Venser takes Alpha");
    // Venser's ETB trigger targets the copied planeswalker.
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        ),
        "Venser trigger pauses for its target, got {}",
        runner.waiting_for_kind()
    );
    runner
        .act(GameAction::SelectTargets {
            targets: vec![TargetRef::Object(imposter)],
        })
        .expect("Venser targets the copy");
    // Resolve the trigger: the copy returns to hand while the loyalty
    // ability is still controlled below it.
    for _ in 0..64 {
        if !runner.state().stack.iter().any(|e| e.source_id == venser) {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass toward Venser trigger resolution");
    }
    assert_eq!(
        runner.state().objects[&imposter].zone,
        Zone::Hand,
        "Venser returned the copy to hand"
    );
    assert!(
        runner.state().stack.iter().any(|e| {
            matches!(
                &e.kind,
                engine::types::game_state::StackEntryKind::ActivatedAbility { .. }
            )
        }),
        "the sector-counter loyalty is still on the stack"
    );
    assert_eq!(
        runner.state().objects[&venser].sector,
        Some(Sector::Alpha),
        "reach-guard: Venser holds Alpha before the loyalty resolves"
    );

    // Resolve the loyalty: its Choose(sector) must prompt before counters.
    for _ in 0..64 {
        if !matches!(runner.state().waiting_for, WaitingFor::Priority { .. }) {
            break;
        }
        if runner.state().stack.is_empty() {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("pass toward loyalty resolution");
    }
    // The loyalty names its sector now: choose Alpha, Venser's sector.
    let WaitingFor::NamedChoice { options, .. } = runner.state().waiting_for.clone() else {
        panic!(
            "loyalty must prompt for its sector, got {}",
            runner.waiting_for_kind()
        );
    };
    let alpha = options
        .iter()
        .find(|option| option.eq_ignore_ascii_case("alpha"))
        .expect("Alpha is offered")
        .clone();
    runner
        .act(GameAction::ChooseOption { choice: alpha })
        .expect("choose Alpha");
    // Drain the rest: the loyalty finishes, counters land.
    for _ in 0..64 {
        if runner.state().stack.is_empty()
            && matches!(runner.state().waiting_for, WaitingFor::Priority { .. })
        {
            break;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("settle the loyalty");
    }
    assert!(runner.state().stack.is_empty(), "the loyalty resolved");
    // Post-resolution wipe boundary: the loyalty has left the stack and no
    // sculptor permanent remains, so designations fall away — but only after
    // the counters landed (CR 702.158b kept them through the resolution).
    assert_eq!(
        runner.state().objects[&venser].sector,
        None,
        "post-resolution wipe: no sculptor permanent or ability remains"
    );
    assert_eq!(
        runner.state().objects[&venser]
            .counters(Reader::Outside)
            .get(&CounterType::Plus1Plus1)
            .copied(),
        Some(1),
        "the printed sequence puts the counter on Venser"
    );
}

/// F4 (review round 2): a thousands-strong mandatory choice completes inside
/// the native transport limit. Past the per-prompt cap the offer chunks; each
/// chunk answers in full and the remainder re-parks through the SBA fixpoint
/// until every unassigned creature is assigned — one 4,096-creature submission
/// would exceed the 64 KiB inbound frame ceiling.
#[test]
fn sector_offer_chunks_large_mandatory_choice_within_transport() {
    let cap = engine::game::sba::MAX_SECTOR_PROMPT_CREATURES;
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor);
    for i in 0..(cap + 5) {
        scenario.add_creature(P1, &format!("Grizzly Bears {i}"), 2, 2);
    }
    let mut runner = scenario.build();

    drive_sba(&mut runner);
    // First chunk: exactly the cap, answered in full.
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P1, "non-sculptor P1 assigns first");
    assert_eq!(offered.len(), cap, "the offer chunks at the transport cap");
    runner
        .act(assign_all(&offered, Sector::Alpha))
        .expect("chunk one is the next legal response");
    // The remainder re-parks through the fixpoint and completes.
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P1, "P1 still owes the remainder");
    assert_eq!(offered.len(), 5, "the remainder re-parks");
    runner
        .act(assign_all(&offered, Sector::Beta))
        .expect("the remainder is the next legal response");
    // P0's sculptor prompt follows; drain everything and prove full coverage.
    drain_sector_prompts(&mut runner, Sector::Gamma);
    assert!(
        matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
        "the mandatory choice completed, got {}",
        runner.waiting_for_kind()
    );
    let unassigned = runner
        .state()
        .battlefield
        .iter()
        .filter(|id| {
            let obj = &runner.state().objects[*id];
            obj.controller == P1 && obj.sector.is_none()
        })
        .count();
    assert_eq!(unassigned, 0, "every creature took a sector across chunks");
}

/// F2 (review round 2): a concession strands a sector offer on a departed
/// candidate. P2 controls P1's Bears (Control Magic's grip) when Space
/// Beleren opens P2's sector choice; P1's public concession removes the Bears
/// with their owner (CR 800.4a). The prompt must prune to the survivors so
/// P2's next legal response validates — sending the stale Bears or omitting
/// the survivor both failed before the fix.
#[test]
fn sector_offer_prunes_departed_candidate_on_concession() {
    let mut scenario = GameScenario::new_n_player(3, 7);
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature(P0, "Space Beleren", 2, 2)
        .with_keyword(Keyword::SpaceSculptor);
    let stolen = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let kept = scenario.add_creature(P2, "Silvercoat Lion", 2, 2).id();
    let mut runner = scenario.build();
    // Control Magic's grip, set directly (both the live controller and the
    // base the layer recompute reads, or the SBA sweep would revert it):
    // the concession and the submission below ride the public paths.
    let gripped = runner.state_mut().objects.get_mut(&stolen).unwrap();
    gripped.controller = P2;
    gripped.base_controller = Some(P2);

    drive_sba(&mut runner);
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P2, "non-sculptor P2 assigns before sculptor P0");
    assert_eq!(
        offered,
        vec![stolen.min(kept), stolen.max(kept)],
        "P2's offer names both controlled creatures"
    );

    // P1 concedes publicly; the stolen Bears leave with their owner.
    runner
        .act(GameAction::Concede { player_id: P1 })
        .expect("a public concession is always legal");
    assert!(
        !runner.state().objects.contains_key(&stolen)
            || runner.state().objects[&stolen].zone != Zone::Battlefield,
        "reach-guard: the stolen Bears left the battlefield with P1"
    );

    // The prompt prunes to the survivor; the pruned submission validates.
    let (player, offered) = sector_prompt(&runner);
    assert_eq!(player, P2, "the choice stays attached to surviving P2");
    assert_eq!(offered, vec![kept], "the departed Bears leave the offer");
    runner
        .act(assign_all(&offered, Sector::Beta))
        .expect("the pruned offer is the next legal response");
    assert_eq!(
        runner.state().objects[&kept].sector,
        Some(Sector::Beta),
        "the survivor takes its sector"
    );
}
