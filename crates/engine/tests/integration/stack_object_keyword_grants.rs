//! CR 613.1 + CR 611.2c + CR 400.7a: a continuous effect that grants a keyword to an
//! object on the STACK must actually land on that object.
//!
//! THE DEFECT (task #125). A triggered ability whose `GenericEffect` grants a keyword to
//! `TriggeringSource` registers a transient continuous effect (TCE) whose `affected` filter
//! is `TargetFilter::SpecificObject { id }` (`effects/effect.rs::register_transient_effect`).
//! The layer pass then computes the ZONES it must scan for that filter's affected population
//! via `layers::continuous_effect_scan_zones`. `SpecificObject` is an IDENTITY reference — it
//! carries no zone marker — so `TargetFilter::extract_in_zone()` returned `None` for it, the
//! accumulated zone set came back empty, and the pass fell back to `[Zone::Battlefield]`.
//!
//! A spell on the stack is not in `Zone::Battlefield`, so it was never in the scanned
//! population and the grant was **silently dropped**. The effect resolved, the TCE was
//! registered, and nothing happened.
//!
//! THE CLASS IS EXACTLY 2 FACES, and the discriminator is the battlefield/stack line.
//! Measured over the card-data export: 16 faces carry the identical
//! `AddKeyword → TriggeringSource` AST shape, but 14 of them fire on BATTLEFIELD trigger
//! modes (Crews / SaddlesOrCrews / Attacks / ChangesZone), where `TriggeringSource` resolves
//! to a battlefield permanent and the grant landed fine. Only the 2 `SpellCast` faces aim at
//! a STACK object:
//!
//!   * Taigam, Ojutai Master — grants `Rebound` to the instant/sorcery just cast.
//!   * Waystone's Guidance   — grants `Mobilize 1` to the first creature spell each turn.
//!
//! Both are exercised below from their VERBATIM Oracle text through the real cast pipeline.
//! `ogre_battledriver_*` is the BATTLEFIELD REGRESSION WITNESS: the same AST shape on the
//! battlefield side of the line, which must be UNCHANGED by the fix.
//!
//! THE TWO FACES ARE NOT EQUALLY BROKEN — measured, and worth stating precisely, because the
//! naive reading ("both cards are dead") is wrong. Both faces drop the grant while the spell
//! is ON THE STACK. But `ObjectId` is stable across the stack → battlefield move, so a
//! PERMANENT spell picks the grant back up from the battlefield scan the instant it resolves.
//! Consequently Waystone's mobilize reached the creature even pre-fix, and only TAIGAM had a
//! broken end-to-end outcome — rebound is the one keyword here that must FUNCTION while the
//! spell is still on the stack (CR 702.88a). Each test below states which side of that line it
//! is on, and no test in this file claims to witness a defect it did not actually go red on.
//!
//! CR references (each grep-verified against docs/MagicCompRules.txt):
//!
//! - CR 613.1: an object's characteristics are computed by applying all applicable continuous
//!   effects in layers. It speaks of OBJECTS, not permanents.
//! - CR 611.2c: the set of objects a resolution-generated continuous effect affects is
//!   determined when the effect begins, and does not change afterward.
//! - CR 400.7a: effects from triggered abilities that change the characteristics of a PERMANENT
//!   SPELL on the stack continue to apply to the permanent that spell becomes.
//! - CR 702.88a: rebound is a static ability that FUNCTIONS WHILE THE SPELL IS ON THE STACK; a
//!   rebound spell cast from hand is exiled as it resolves instead of being put into its
//!   owner's graveyard, and offers a next-upkeep recast.
//! - CR 608.2n: an instant/sorcery goes to its owner's graveyard as the final step of
//!   resolution — the destination rebound displaces. This is what makes the Exile assertion a
//!   real end-to-end discriminator rather than a restatement of the keyword assertion.

use engine::ai_support::{legal_actions, legal_actions_for_viewer, AiDecisionContract};
use engine::game::combat::AttackTarget;
use engine::game::engine::EngineError;
use engine::game::filter_state_for_viewer;
use engine::game::functioning_abilities::active_static_definitions;
use engine::game::game_object::ObjectIncarnationRefExt;
use engine::game::interaction::{
    bind_interaction_authority, derive_viewer_interaction, submit_interaction,
};
use engine::game::keywords::stack_has_split_second;
use engine::game::layers::{flush_layers, mark_layers_full};
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, Outcome, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::types::ability::{
    ContinuousModification, DelayedTriggerCondition, KeywordAction, TargetRef,
};
use engine::types::actions::{AlternativeCastDecision, GameAction};
use engine::types::card_type::CoreType;
use engine::types::counter::CounterType;
use engine::types::events::GameEvent;
use engine::types::game_state::{
    AlternativeCastKeyword, CastPaymentMode, GameState, PayCostKind, PersistedGameState,
    StackEntryKind, WaitingFor,
};
use engine::types::identifiers::{ObjectId, ObjectIncarnationRef};
use engine::types::interaction::{
    InteractionActionCode, InteractionAvailability, InteractionChoice, InteractionOpportunity,
    InteractionOpportunityResponse, InteractionPresentationSurface, InteractionReasonCode,
    InteractionResponse, InteractionResponseSpec, InteractionSessionId, InteractionSubmission,
};
use engine::types::keywords::Keyword;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::statics::StaticMode;
use engine::types::zones::Zone;
use engine::types::PlayerId;

/// Taigam, Ojutai Master — 3/4. VERBATIM Oracle text (verified against card-data.json).
const TAIGAM: &str = "Instant, sorcery, and Dragon spells you control can't be countered.\nWhenever you cast an instant or sorcery spell from your hand, if Taigam attacked this turn, that spell gains rebound.";

/// Waystone's Guidance — enchantment. VERBATIM Oracle text (verified against card-data.json).
const WAYSTONES_GUIDANCE: &str = "Attacking tokens you control get +1/+0.\nWhenever you cast your first creature spell each turn, that spell gains mobilize 1.";

/// Ogre Battledriver — 3/3. VERBATIM Oracle text (verified against card-data.json).
/// The BATTLEFIELD-side member of the same AST class: `AddKeyword(Haste) → TriggeringSource`.
const OGRE_BATTLEDRIVER: &str = "Whenever another creature you control enters, that creature gets +2/+0 and gains haste until end of turn. (It can attack and {T} this turn.)";

/// Does `id` carry a keyword of the same KIND as `probe`? Mirrors the engine's own
/// `keywords::has_keyword`, which compares by discriminant — so `Mobilize(_)` matches any N.
fn has_kw(state: &GameState, id: ObjectId, probe: &Keyword) -> bool {
    state
        .objects
        .get(&id)
        .is_some_and(|o| engine::game::keywords::has_keyword(o, probe))
}

/// Put Taigam on the battlefield, swing with him (so his `AttackedThisTurn`
/// intervening-if is TRUE), and return to a main phase holding `spell` in hand.
///
/// `attacks` is the axis that turns the intervening-if on and off — it is the
/// CR 603.4 control, not a convenience.
///
/// The scenario is PLACED at `PreCombatMain` via `at_phase` rather than advanced into it:
/// advancing from turn 1 would run the draw step against an empty library, decking the player
/// and ending the game before a single spell could be cast.
fn taigam_board(
    spell_is_instant: bool,
    attacks: bool,
) -> (engine::game::scenario::GameRunner, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let taigam = scenario
        .add_creature_from_oracle(P0, "Taigam, Ojutai Master", 3, 4, TAIGAM)
        .id();
    let spell = if spell_is_instant {
        scenario
            .add_spell_to_hand_from_oracle(P0, "Test Instant", true, "You gain 3 life.")
            .id()
    } else {
        // NEGATIVE CONTROL vehicle: a CREATURE spell. Taigam's `valid_card` is
        // Or[Instant, Sorcery], so his trigger must NOT fire for this one.
        scenario
            .add_creature_to_hand_from_oracle(P0, "Test Creature", 2, 2, "")
            .id()
    };
    let mut runner = scenario.build();

    if attacks {
        runner.advance_to_combat();
        runner
            .declare_attackers(&[(taigam, AttackTarget::Player(P1))])
            .expect("Taigam must be able to attack");
        runner.combat_damage();
        runner.advance_to_phase(Phase::PostCombatMain);
    }

    (runner, taigam, spell)
}

// ===========================================================================
// HARNESS POSITIVE CONTROL — makes every zero below meaningful.
// ===========================================================================

/// PREMISE. Taigam's trigger must actually FIRE: after committing the cast, the stack must
/// hold TWO entries — the spell itself and Taigam's triggered ability on top of it.
///
/// Without this, a missing `Rebound` below could mean "the trigger never fired" (a targeting
/// or intervening-if bug) rather than "the grant was dropped by the layer pass". This is the
/// assertion that localizes the defect to the LAYER and not to the trigger machinery.
#[test]
fn premise_taigam_trigger_fires_when_he_attacked() {
    let (mut runner, taigam, spell) = taigam_board(true, true);
    runner.cast(spell).commit();

    assert!(
        runner.state().objects.contains_key(&taigam),
        "PREMISE: Taigam must still be alive — this is NOT the purged-source seam"
    );
    assert_eq!(
        runner.state().stack.len(),
        2,
        "PREMISE: the stack must hold the spell AND Taigam's triggered ability. If this is 1 \
         the trigger never fired and every assertion in this file is testing the wrong seam."
    );
}

/// CR 603.4 FIRST-CHECK CONTROL. If Taigam did NOT attack, the intervening-if is false and
/// the ability never triggers — so the spell must not gain rebound for a reason that has
/// nothing to do with the layer pass. This is what stops the fix from being a blanket
/// "grant rebound to everything".
#[test]
fn taigam_that_did_not_attack_never_triggers() {
    let (mut runner, _taigam, spell) = taigam_board(true, false);
    runner.cast(spell).commit();

    assert_eq!(
        runner.state().stack.len(),
        1,
        "CR 603.4: with Taigam not having attacked, the intervening-if is FALSE at the trigger \
         event and only the spell itself is on the stack"
    );
    runner.advance_until_stack_empty();
    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Graveyard,
        "CR 608.2n: an instant with no rebound goes to the graveyard"
    );
}

// ===========================================================================
// FACE 1 — Taigam, Ojutai Master. PRIMARY WITNESS, RED before the fix.
// ===========================================================================

/// PRIMARY WITNESS — RED before the fix.
///
/// Taigam attacked, so his trigger fires and resolves. Resolving it registers a TCE granting
/// `Rebound` to the spell — which is ON THE STACK. Pre-fix the layer pass scanned only
/// `Zone::Battlefield` for the `SpecificObject` affected filter, never saw the stack object,
/// and the keyword never appeared.
///
/// This asserts the keyword on the STACK OBJECT ITSELF, at the moment CR 702.88a says rebound
/// must function ("a static ability that functions while the spell is on the stack") — before
/// the spell resolves.
#[test]
fn taigam_grants_rebound_to_the_spell_while_it_is_on_the_stack() {
    let (mut runner, _taigam, spell) = taigam_board(true, true);
    runner.cast(spell).commit();

    // Resolve ONLY Taigam's triggered ability (top of stack). The spell stays on the stack
    // underneath it — which is exactly where rebound has to be live.
    runner.resolve_top();

    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Stack,
        "PREMISE: the spell must still be ON THE STACK when we look for the granted keyword"
    );
    assert!(
        has_kw(runner.state(), spell, &Keyword::Rebound),
        "CR 613.1 + CR 702.88a: Taigam's resolved trigger grants rebound to the spell, and \
         rebound is a static ability that FUNCTIONS WHILE THE SPELL IS ON THE STACK. Pre-fix \
         the layer pass scanned only Zone::Battlefield for the SpecificObject affected filter, \
         so the grant was silently dropped and this read []."
    );
}

/// END-TO-END WITNESS — RED before the fix.
///
/// The keyword assertion above could in principle be satisfied without the rest of the rules
/// engine noticing. This drives the DOWNSTREAM rules behavior: a spell that has rebound as it
/// resolves is EXILED instead of going to the graveyard (CR 702.88a displacing CR 608.2n), and
/// arms exactly one next-upkeep recast (CR 603.7a).
///
/// Pre-fix: `mercy zone = Graveyard`, zero delayed triggers.
#[test]
fn taigam_granted_rebound_exiles_the_spell_and_arms_the_recast_cr_702_88a() {
    let (mut runner, _taigam, spell) = taigam_board(true, true);
    runner.cast(spell).commit();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&spell].zone,
        Zone::Exile,
        "CR 702.88a: a spell that has rebound as it resolves is EXILED instead of being put \
         into its owner's graveyard (CR 608.2n displaced). Pre-fix the grant never landed, so \
         the spell resolved normally into the graveyard."
    );
    assert_eq!(
        runner.state().delayed_triggers.len(),
        1,
        "CR 603.7a + CR 702.88a: rebound arms exactly one next-upkeep 'you may cast this card \
         from exile' delayed triggered ability"
    );
}

/// NEGATIVE CONTROL — the fix must not FABRICATE grants.
///
/// Taigam's `valid_card` is Or[Instant, Sorcery]. Casting a CREATURE spell with an attacking
/// Taigam on board must not trigger him at all, so the creature spell must never gain rebound.
/// A fix that made every stack object eligible for every TCE would fail here.
#[test]
fn taigam_does_not_grant_rebound_to_a_creature_spell() {
    let (mut runner, _taigam, creature) = taigam_board(false, true);
    runner.cast(creature).commit();

    assert_eq!(
        runner.state().stack.len(),
        1,
        "Taigam triggers only on instant/sorcery spells — a creature spell must not trigger him"
    );
    runner.advance_until_stack_empty();
    assert!(
        !has_kw(runner.state(), creature, &Keyword::Rebound),
        "the fix must widen the layer pass's ZONE DOMAIN, not its affected set — a spell \
         Taigam never triggered on must not acquire rebound"
    );
}

// ===========================================================================
// FACE 2 — Waystone's Guidance. SECOND WITNESS, RED before the fix.
// ===========================================================================

/// SECOND FACE — RED before the fix. This is what converts the defect from a single-card
/// anecdote into a measured 2-face CLASS: a different keyword (`Mobilize 1`, not `Rebound`),
/// a different trigger constraint (`NthSpellThisTurn`, not an intervening-if), a different
/// spell type (creature, not instant) — and the identical inert grant.
#[test]
fn waystones_guidance_grants_mobilize_to_the_creature_spell_on_the_stack() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Waystone's Guidance", 0, 0, WAYSTONES_GUIDANCE)
        .as_enchantment();
    let creature = scenario
        .add_creature_to_hand_from_oracle(P0, "Test Creature", 2, 2, "")
        .id();
    let mut runner = scenario.build();

    runner.cast(creature).commit();
    assert_eq!(
        runner.state().stack.len(),
        2,
        "PREMISE: Waystone's Guidance must trigger on the first creature spell cast this turn. \
         If this is 1 the trigger never fired and the assertion below tests the wrong seam."
    );

    // Resolve ONLY the triggered ability; the creature spell stays on the stack beneath it.
    runner.resolve_top();

    assert_eq!(
        runner.state().objects[&creature].zone,
        Zone::Stack,
        "PREMISE: the creature spell must still be on the stack when the grant is applied"
    );
    assert!(
        has_kw(
            runner.state(),
            creature,
            &Keyword::Mobilize(engine::types::ability::QuantityExpr::Fixed { value: 1 })
        ),
        "CR 613.1: the resolved trigger grants mobilize 1 to the creature SPELL. Pre-fix the \
         layer pass never scanned the stack for the SpecificObject affected filter, so the \
         grant was silently dropped — the identical inertness Taigam shows with rebound."
    );
}

/// CR 400.7a REGRESSION PIN — GREEN BOTH BEFORE AND AFTER. **This is NOT a witness.**
///
/// "Effects from spells, activated abilities, and triggered abilities that change the
/// characteristics or controller of a permanent spell on the stack continue to apply to the
/// permanent that spell becomes."
///
/// MEASURED, AND IT CORRECTS THE ORIGINAL PREMISE. This assertion passed BEFORE the fix. The
/// reason is that `ObjectId` is stable across the stack → battlefield move, so the moment the
/// creature spell resolves, the very same `SpecificObject` TCE is picked up by the (already
/// working) battlefield scan and the grant lands. So Waystone's Guidance was NOT inert
/// end-to-end the way Taigam is:
///
///   * BOTH faces drop the grant during the STACK WINDOW — that is the 2-face class, and it is
///     witnessed by the sibling test above, which DID go red.
///   * Only TAIGAM has a broken observable OUTCOME, because rebound is the one keyword that
///     must FUNCTION while the spell is on the stack (CR 702.88a). Mobilize is an attack
///     trigger, so its stack-window absence was unobservable at end state.
///
/// It is kept because it locks the CR 400.7a carry-over that the fix must not break: the
/// zone-domain widening re-scans the TCE in the object's CURRENT zone every pass, so a
/// regression that pinned the scan to `Zone::Stack` (rather than following the object) would
/// break exactly here while leaving the stack-window witness green.
#[test]
fn waystones_granted_mobilize_survives_onto_the_permanent_cr_400_7a() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Waystone's Guidance", 0, 0, WAYSTONES_GUIDANCE)
        .as_enchantment();
    let creature = scenario
        .add_creature_to_hand_from_oracle(P0, "Test Creature", 2, 2, "")
        .id();
    let mut runner = scenario.build();

    runner.cast(creature).commit();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&creature].zone,
        Zone::Battlefield,
        "PREMISE: the creature spell must have resolved onto the battlefield"
    );
    assert!(
        has_kw(
            runner.state(),
            creature,
            &Keyword::Mobilize(engine::types::ability::QuantityExpr::Fixed { value: 1 })
        ),
        "CR 400.7a: a triggered ability's effect that changed the characteristics of a PERMANENT \
         SPELL on the stack continues to apply to the permanent that spell becomes. The creature \
         must still have mobilize 1 on the battlefield — otherwise the grant is useless, since \
         mobilize is an attack trigger that can never fire on a spell."
    );
}

// ===========================================================================
// BATTLEFIELD REGRESSION WITNESS — must be GREEN both before AND after.
// ===========================================================================

/// REGRESSION WITNESS — the battlefield side of the same AST class.
///
/// Ogre Battledriver carries the IDENTICAL `GenericEffect{ static_abilities: [AddKeyword →
/// ParentTarget], target: TriggeringSource }` shape as Taigam and Waystone. The only
/// difference is that its `TriggeringSource` resolves to a battlefield permanent. It stands
/// for the 14 faces in the class that already worked.
///
/// This must pass BEFORE the fix (proving the battlefield path was never broken) and AFTER
/// (proving the zone-domain widening did not disturb it). The fix changes what zone a
/// `SpecificObject` filter is scanned in; for a battlefield object that zone is still
/// `Zone::Battlefield`, so this behavior must be byte-for-byte unchanged.
#[test]
fn ogre_battledriver_still_grants_haste_on_the_battlefield() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario
        .add_creature_from_oracle(P0, "Ogre Battledriver", 3, 3, OGRE_BATTLEDRIVER)
        .id();
    let entering = scenario
        .add_creature_to_hand_from_oracle(P0, "Test Creature", 2, 2, "")
        .id();
    let mut runner = scenario.build();

    runner.cast(entering).commit();
    runner.advance_until_stack_empty();

    assert_eq!(
        runner.state().objects[&entering].zone,
        Zone::Battlefield,
        "PREMISE: the creature must have entered the battlefield"
    );
    assert!(
        has_kw(runner.state(), entering, &Keyword::Haste),
        "REGRESSION: Ogre Battledriver's haste grant is the BATTLEFIELD member of the same AST \
         class. It worked before the stack fix and must still work after — the fix widens the \
         SCAN ZONE of a SpecificObject filter to the object's actual zone, which for a \
         battlefield permanent is still Zone::Battlefield."
    );
    assert_eq!(
        runner.state().objects[&entering].power(Reader::Outside),
        Some(4),
        "REGRESSION: the +2/+0 rides on the SAME TCE as the haste grant — if the zone-domain \
         change had disturbed the battlefield population, the pump would vanish with it"
    );
}

// Printed continuous grants with a spell noun shared by two types.
const SAMUT: &str = "Instant and sorcery spells you control have split second. (As long as a spell with split second is on the stack, players can't cast spells or activate abilities that aren't mana abilities.)";
const FIRESONG: &str = "Red instant and sorcery spells you control have lifelink.\nWhenever a white instant or sorcery spell causes you to gain life, Firesong and Sunspeaker deals 3 damage to target creature or player.";
const PESTILENT_SPIRIT: &str = "Menace, deathtouch\nInstant and sorcery spells you control have deathtouch. (Any amount of damage they deal to a creature is enough to destroy it.)";
const PREY_UPON: &str = "Target creature you control fights target creature you don't control. (Each deals damage equal to its power to the other.)";

fn assert_static_keyword_grant(state: &GameState, source: ObjectId, keyword: &Keyword) {
    let source = &state.objects[&source];
    let grant = ContinuousModification::AddKeyword {
        keyword: keyword.clone(),
    };
    assert!(
        active_static_definitions(state, source).any(|def| {
            def.mode == StaticMode::Continuous && def.modifications.contains(&grant)
        }),
        "{} should have an active {keyword:?} grant",
        source.name
    );
}

const BOLT: (&str, &str) = (
    "Lightning Bolt",
    "Lightning Bolt deals 3 damage to any target.",
);
const SPIKE: (&str, &str) = (
    "Lava Spike",
    "Lava Spike deals 3 damage to target player or planeswalker.",
);
const SHOCK: (&str, &str) = ("Shock", "Shock deals 2 damage to any target.");

fn red_spell(
    scenario: &mut GameScenario,
    caster: PlayerId,
    (name, oracle): (&str, &str),
    ty: CoreType,
    subtypes: &[&str],
) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(caster, name, ty == CoreType::Instant, oracle)
        .with_mana_cost(parse_mtgjson_mana_cost("{R}"))
        .with_subtypes(subtypes.to_vec())
        .id()
}

fn seed_mana(scenario: &mut GameScenario, player: PlayerId, colors: &[ManaType]) {
    scenario.with_mana_pool(
        player,
        colors
            .iter()
            .map(|&color| ManaUnit::new(color, ObjectId(0), false, vec![]))
            .collect(),
    );
}

fn assert_live_spell(state: &GameState, spell: ObjectId, caster: PlayerId, ty: CoreType) {
    assert!(state.stack.iter().any(|entry| entry.id == spell
        && entry.controller == caster
        && matches!(entry.kind, StackEntryKind::Spell { .. })));
    let object = &state.objects[&spell];
    assert_eq!(object.zone, Zone::Stack);
    assert_eq!(object.controller, caster);
    assert_eq!(object.card_types.core_types, [ty]);
}

fn assert_resolved(outcome: &Outcome, spell: ObjectId, zone: Zone) {
    outcome.assert_zone(&[spell], zone);
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

fn samut_board() -> (GameScenario, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let samut = scenario
        .add_creature_from_oracle(P1, "Samut, Tyrant of Naktamun", 2, 1, SAMUT)
        .as_legendary()
        .with_subtypes(vec!["Human", "Wizard"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{U}"))
        .controlled_by(P0)
        .id();
    (scenario, samut)
}

fn samut_responses(scenario: &mut GameScenario) -> (ObjectId, ObjectId, ObjectId) {
    let shock = red_spell(scenario, P1, SHOCK, CoreType::Instant, &[]);
    let pyromancer = scenario
        .add_creature_from_oracle(
            P1,
            "Prodigal Pyromancer",
            1,
            1,
            "{T}: This creature deals 1 damage to any target.",
        )
        .with_subtypes(vec!["Human", "Wizard"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{R}"))
        .id();
    let mountain = scenario.add_basic_land(P1, ManaColor::Red);
    seed_mana(scenario, P1, &[ManaType::Red]);
    (shock, pyromancer, mountain)
}

const ELECTRODOMINANCE: &str = "Electrodominance deals X damage to any target. You may cast a spell with mana value X or less from your hand without paying its mana cost.";

fn add_electrodominance(scenario: &mut GameScenario, caster: PlayerId) -> ObjectId {
    scenario
        .add_spell_to_hand_from_oracle(caster, "Electrodominance", true, ELECTRODOMINANCE)
        .with_mana_cost(parse_mtgjson_mana_cost("{X}{R}{R}"))
        .id()
}

fn life_of(state: &GameState, player: PlayerId) -> i32 {
    state
        .players
        .iter()
        .find(|p| p.id == player)
        .map(|p| p.life)
        .expect("player must exist")
}

fn electro_board_with_samut() -> (GameScenario, ObjectId, ObjectId, ObjectId) {
    let (mut scenario, samut) = samut_board();
    let electro = add_electrodominance(&mut scenario, P0);
    let bolt = red_spell(&mut scenario, P0, BOLT, CoreType::Instant, &[]);
    // {2}{R}{R} leaves one red mana for Bolt after Electrodominance resolves.
    seed_mana(&mut scenario, P0, &[ManaType::Red; 5]);
    (scenario, samut, electro, bolt)
}

fn electro_board_without_samut() -> (GameScenario, ObjectId, ObjectId) {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    let electro = add_electrodominance(&mut scenario, P0);
    let bolt = red_spell(&mut scenario, P0, BOLT, CoreType::Instant, &[]);
    // Exactly {2}{R}{R}; CR 608.2g casts Bolt without paying its mana cost.
    seed_mana(&mut scenario, P0, &[ManaType::Red; 4]);
    (scenario, electro, bolt)
}

fn pass_priority_until(runner: &mut GameRunner, done: impl Fn(&GameState) -> bool) {
    for _ in 0..8 {
        if done(runner.state()) {
            return;
        }
        assert!(
            matches!(runner.state().waiting_for, WaitingFor::Priority { .. }),
            "expected Priority while settling, got {:?}",
            runner.state().waiting_for
        );
        runner
            .act(GameAction::PassPriority)
            .expect("pass priority while settling");
    }
    panic!(
        "never reached the expected state: {:?}",
        runner.state().waiting_for
    );
}

fn stack_ids(state: &GameState) -> Vec<ObjectId> {
    state.stack.iter().map(|entry| entry.id).collect()
}

fn is_split_second_refusal(err: &EngineError) -> bool {
    matches!(err, EngineError::ActionNotAllowed(message)
        if message == "Split second prevents activating a non-mana ability")
}

fn shock_offer(actions: &[GameAction], shock: ObjectId) -> bool {
    actions.iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == shock),
    )
}

fn pyromancer_offer(actions: &[GameAction], pyromancer: ObjectId) -> Option<&GameAction> {
    actions.iter().find(|action| matches!(action, GameAction::ActivateAbility { source_id, ability_index: 0, .. } if *source_id == pyromancer))
}

#[test]
fn samut_grants_split_second_to_both_spell_types_and_limits_priority_responses() {
    for (spell, ty, subtypes) in [
        (BOLT, CoreType::Instant, &[][..]),
        (SPIKE, CoreType::Sorcery, &["Arcane"][..]),
    ] {
        let (mut scenario, samut) = samut_board();
        let burn = red_spell(&mut scenario, P0, spell, ty, subtypes);
        let (shock, pyromancer, mountain) = samut_responses(&mut scenario);
        seed_mana(&mut scenario, P0, &[ManaType::Red]);
        let mut runner = scenario.build();

        let mut cast = runner.cast(burn).target_player(P1).commit();
        assert_live_spell(cast.state(), burn, P0, ty);
        assert_eq!(cast.state().objects[&samut].owner, P1);
        assert_eq!(cast.state().objects[&samut].controller, P0);
        assert!(
            has_kw(cast.state(), burn, &Keyword::SplitSecond),
            "{}",
            spell.0
        );
        assert!(stack_has_split_second(cast.state()));

        // CR 702.61a / CR 702.61b: the opponent reaches priority with an
        // otherwise-legal instant, nonmana activation and mana activation.
        cast.act(GameAction::PassPriority).unwrap();
        assert!(matches!(
            cast.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
        assert_live_spell(cast.state(), burn, P0, ty);
        let (actions, _, actions_by_object) = legal_actions_for_viewer(cast.state(), P1);
        assert!(!shock_offer(&actions, shock));
        assert!(pyromancer_offer(&actions, pyromancer).is_none());
        let err = cast
            .act(GameAction::ActivateAbility {
                source_id: pyromancer,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect_err("ordinary nonmana activation is prohibited");
        assert!(is_split_second_refusal(&err), "{err:?}");
        assert!(!cast.state().objects[&pyromancer].tapped);
        assert_eq!(cast.state().stack.len(), 1);
        let mana = actions_by_object
            .get(&mountain)
            .and_then(|actions| {
                actions
                    .iter()
                    .find(|action| matches!(action, GameAction::TapLandForMana { .. }))
            })
            .cloned()
            .expect("Mountain can still make mana");
        let before = cast.state().players[1].mana_pool.clone();
        cast.act(mana).unwrap();
        let after = &cast.state().players[1].mana_pool;
        assert_eq!(after.total(), before.total() + 1);
        assert_eq!(
            after.count_color(ManaType::Red),
            before.count_color(ManaType::Red) + 1
        );
        assert!(cast.state().objects[&mountain].tapped);
        assert_eq!(stack_ids(cast.state()), [burn]);
        assert!(matches!(
            cast.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));

        let outcome = cast.resolve();
        outcome.assert_life_delta(P1, -3);
        assert_resolved(&outcome, burn, Zone::Graveyard);
        assert!(!stack_has_split_second(outcome.state()));
        runner.act(GameAction::PassPriority).unwrap();
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::Priority { player: P1 }
        ));
        let (actions, _, _) = legal_actions_for_viewer(runner.state(), P1);
        assert!(shock_offer(&actions, shock));
        assert!(pyromancer_offer(&actions, pyromancer).is_some());
    }
}

#[test]
fn samut_limits_the_grant_by_spell_controller_and_type() {
    let (mut scenario, samut) = samut_board();
    let bolt = red_spell(&mut scenario, P1, BOLT, CoreType::Instant, &[]);
    seed_mana(&mut scenario, P1, &[ManaType::Red]);
    let mut runner = scenario.build();
    runner.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        runner.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    let cast = runner.cast(bolt).target_player(P0).commit();
    assert_live_spell(cast.state(), bolt, P1, CoreType::Instant);
    assert_eq!(cast.state().objects[&samut].zone, Zone::Battlefield);
    assert_eq!(cast.state().objects[&samut].owner, P1);
    assert_eq!(cast.state().objects[&samut].controller, P0);
    assert_static_keyword_grant(cast.state(), samut, &Keyword::SplitSecond);
    assert!(!has_kw(cast.state(), bolt, &Keyword::SplitSecond));
    let outcome = cast.resolve();
    outcome.assert_life_delta(P0, -3);
    assert_resolved(&outcome, bolt, Zone::Graveyard);

    let (mut scenario, samut) = samut_board();
    let bears = scenario
        .add_creature_to_hand_from_oracle(P0, "Grizzly Bears", 2, 2, "")
        .with_subtypes(vec!["Bear"])
        .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
        .id();
    let (shock, pyromancer, _) = samut_responses(&mut scenario);
    seed_mana(&mut scenario, P0, &[ManaType::Green, ManaType::Green]);
    let mut runner = scenario.build();
    let mut cast = runner.cast(bears).commit();
    assert_live_spell(cast.state(), bears, P0, CoreType::Creature);
    assert_static_keyword_grant(cast.state(), samut, &Keyword::SplitSecond);
    assert!(!has_kw(cast.state(), bears, &Keyword::SplitSecond));
    cast.act(GameAction::PassPriority).unwrap();
    assert!(matches!(
        cast.state().waiting_for,
        WaitingFor::Priority { player: P1 }
    ));
    let (actions, _, _) = legal_actions_for_viewer(cast.state(), P1);
    assert!(shock_offer(&actions, shock));
    cast.act(
        pyromancer_offer(&actions, pyromancer)
            .expect("Pyromancer can respond")
            .clone(),
    )
    .unwrap();
    let target = TargetRef::Player(P0);
    assert!(
        matches!(&cast.state().waiting_for, WaitingFor::TargetSelection { player: P1, target_slots, .. }
        if target_slots.len() == 1 && target_slots[0].legal_targets.contains(&target))
    );
    cast.act(GameAction::ChooseTarget {
        target: Some(target),
    })
    .unwrap();
    assert!(cast.state().objects[&pyromancer].tapped);
    assert!(matches!(cast.state().stack.last(), Some(entry)
        if entry.controller == P1 && matches!(&entry.kind, StackEntryKind::ActivatedAbility { source_id, .. } if *source_id == pyromancer)));
    let outcome = cast.resolve();
    outcome.assert_life_delta(P0, -1);
    assert_resolved(&outcome, bears, Zone::Battlefield);
}

/// Builds the scenario and hands P1 the turn: P1 is active with priority in an
/// empty main phase.
fn build_on_p1_turn(scenario: GameScenario) -> GameRunner {
    let mut runner = scenario.build();
    let state = runner.state_mut();
    state.active_player = P1;
    state.priority_player = P1;
    state.waiting_for = WaitingFor::Priority { player: P1 };
    runner
}

fn assert_p1_priority(state: &GameState) {
    assert!(
        matches!(state.waiting_for, WaitingFor::Priority { player: P1 }),
        "expected P1's priority, got {:?}",
        state.waiting_for
    );
}

/// From P1's priority: P1 passes, P0 casts Bolt at P1 with Samut's split second,
/// and P0 passes priority back to P1.
fn p0_answers_with_split_second_bolt(runner: &mut GameRunner, bolt: ObjectId) {
    assert_p1_priority(runner.state());
    runner.act(GameAction::PassPriority).unwrap();
    runner.cast(bolt).target_player(P1).commit();
    runner.act(GameAction::PassPriority).unwrap();
    assert_live_spell(runner.state(), bolt, P0, CoreType::Instant);
    assert!(has_kw(runner.state(), bolt, &Keyword::SplitSecond));
    assert_eq!(
        runner.state().stack.last().map(|entry| entry.id),
        Some(bolt)
    );
    assert_p1_priority(runner.state());
}

/// The parts of the state an activation's prompt, payment or stack entry would
/// change: the pending decision, the stack, tapped permanents and P1's mana.
fn activation_footprint(
    state: &GameState,
) -> (WaitingFor, Vec<ObjectId>, Vec<(ObjectId, bool)>, usize) {
    (
        state.waiting_for.clone(),
        stack_ids(state),
        state
            .battlefield
            .iter()
            .map(|id| (*id, state.objects[id].tapped))
            .collect(),
        state.players[1].mana_pool.total(),
    )
}

/// CR 702.61a: crew is an activated ability that isn't a mana ability, so it
/// can't be activated while any spell on the stack has split second, even with a
/// triggered ability above that spell. CR 702.61b: turning a creature face up is
/// a special action and its trigger still goes on the stack. The restriction
/// ends with the split-second spell, while an ordinary spell is still pending.
#[test]
fn samut_split_second_stops_crew_until_the_spell_leaves_the_stack() {
    let db = crate::support::shared_card_db().expect("fixture database");
    let (mut scenario, _) = samut_board();
    let bolt = red_spell(&mut scenario, P0, BOLT, CoreType::Instant, &[]);
    seed_mana(&mut scenario, P0, &[ManaType::Red]);
    let copter = scenario.add_real_card(P1, "Smuggler's Copter", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let seer = scenario.add_real_card(P1, "Fathom Seer", Zone::Hand, db);
    let shock = red_spell(&mut scenario, P1, SHOCK, CoreType::Instant, &[]);
    let islands = [
        scenario.add_basic_land(P1, ManaColor::Blue),
        scenario.add_basic_land(P1, ManaColor::Blue),
    ];
    scenario.add_basic_land(P1, ManaColor::Red);
    // {3} for the face-down Seer; the Mountain pays for Shock.
    seed_mana(&mut scenario, P1, &[ManaType::Colorless; 3]);
    // Fathom Seer draws two cards.
    scenario.with_library_top(P1, &["Opt", "Ponder", "Preordain"]);
    let mut runner = build_on_p1_turn(scenario);

    // Setup: Fathom Seer resolves face down.
    let card_id = runner.state().objects[&seer].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: seer,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .unwrap();
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::AlternativeCastChoice {
                keyword: AlternativeCastKeyword::FaceDown,
                ..
            }
        ),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseAlternativeCast {
            choice: AlternativeCastDecision::Alternative,
        })
        .unwrap();
    runner.resolve_top();
    assert_eq!(runner.state().objects[&seer].zone, Zone::Battlefield);
    assert!(runner.state().objects[&seer].face_down);

    // P1's ordinary Shock, then P0's split-second Bolt above it.
    assert_p1_priority(runner.state());
    runner.cast(shock).target_player(P0).commit();
    p0_answers_with_split_second_bolt(&mut runner, bolt);
    assert_eq!(stack_ids(runner.state()), [shock, bolt]);
    assert!(!has_kw(runner.state(), shock, &Keyword::SplitSecond));

    let crew = GameAction::CrewVehicle {
        vehicle_id: copter,
        creature_ids: vec![],
    };
    let assert_crew_refused = |runner: &mut GameRunner| {
        let before = activation_footprint(runner.state());
        let err = runner
            .act(crew.clone())
            .expect_err("crew can't be activated under split second");
        assert!(is_split_second_refusal(&err), "{err:?}");
        assert_eq!(activation_footprint(runner.state()), before);
        assert!(!runner.state().objects[&bears].tapped);
    };
    assert_crew_refused(&mut runner);
    let (viewer_actions, _, _) = legal_actions_for_viewer(runner.state(), P1);
    assert!(!viewer_actions.contains(&crew));
    assert!(!legal_actions(runner.state()).contains(&crew));

    // Turning Fathom Seer face up is still offered, and its trigger goes above Bolt.
    let turn_up = GameAction::TurnFaceUp {
        object_id: seer,
        x: Some(0),
    };
    assert!(viewer_actions.contains(&turn_up), "{viewer_actions:?}");
    runner.act(turn_up).unwrap();
    let WaitingFor::PayCost {
        player: P1,
        kind: PayCostKind::ReturnToHand,
        count: 2,
        choices,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected the return-two-Islands payment, got {:?}",
            runner.state().waiting_for
        );
    };
    assert!(islands.iter().all(|island| choices.contains(island)));
    runner
        .act(GameAction::SelectCards {
            cards: islands.to_vec(),
        })
        .unwrap();
    assert!(!runner.state().objects[&seer].face_down);
    for island in islands {
        assert_eq!(runner.state().objects[&island].zone, Zone::Hand);
    }
    assert_eq!(runner.state().stack.len(), 3);
    assert_eq!(stack_ids(runner.state())[..2], [shock, bolt]);
    let trigger = runner.state().stack.last().unwrap();
    assert_eq!(trigger.controller, P1);
    assert!(
        matches!(&trigger.kind, StackEntryKind::TriggeredAbility { source_id, .. } if *source_id == seer),
        "{:?}",
        trigger.kind
    );
    assert_p1_priority(runner.state());
    assert_crew_refused(&mut runner);

    // The trigger resolves, then Bolt; Shock is still pending.
    runner.resolve_top();
    assert_eq!(stack_ids(runner.state()), [shock, bolt]);
    runner.resolve_top();
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Graveyard);
    assert_eq!(stack_ids(runner.state()), [shock]);
    assert!(!stack_has_split_second(runner.state()));
    assert_p1_priority(runner.state());

    // The same crew activation is now offered, accepted and resolves.
    let (viewer_actions, _, _) = legal_actions_for_viewer(runner.state(), P1);
    assert!(viewer_actions.contains(&crew), "{viewer_actions:?}");
    assert!(legal_actions(runner.state()).contains(&crew));
    runner.act(crew).unwrap();
    assert!(
        matches!(&runner.state().waiting_for, WaitingFor::CrewVehicle { player: P1, vehicle_id, eligible_creatures, .. }
            if *vehicle_id == copter && eligible_creatures.contains(&bears)),
        "{:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::CrewVehicle {
            vehicle_id: copter,
            creature_ids: vec![bears],
        })
        .unwrap();
    assert!(runner.state().objects[&bears].tapped);
    assert!(matches!(
        runner.state().stack.last().map(|entry| &entry.kind),
        Some(StackEntryKind::KeywordAction {
            action: KeywordAction::Crew { .. }
        })
    ));
    runner.resolve_top();
    let types = &runner.state().objects[&copter].card_types.core_types;
    assert!(types.contains(&CoreType::Artifact) && types.contains(&CoreType::Creature));
    assert_eq!(stack_ids(runner.state()), [shock]);
    assert_p1_priority(runner.state());
}

/// CR 702.61a: equip, station and saddle are activated abilities that aren't
/// mana abilities, so split second refuses each of them. They are also
/// sorcery-speed (CR 702.6a, CR 702.184a, CR 702.171a), so the reason given is
/// what shows the split-second check was reached. The control submits the same
/// action in the empty main phase the Bolt was cast into.
#[test]
fn samut_split_second_refuses_equip_station_and_saddle() {
    let db = crate::support::shared_card_db().expect("fixture database");
    let (mut scenario, _) = samut_board();
    let bolt = red_spell(&mut scenario, P0, BOLT, CoreType::Instant, &[]);
    seed_mana(&mut scenario, P0, &[ManaType::Red]);
    let bonesplitter = scenario.add_real_card(P1, "Bonesplitter", Zone::Battlefield, db);
    let seedship = scenario.add_real_card(P1, "Sledge-Class Seedship", Zone::Battlefield, db);
    let possum = scenario.add_real_card(P1, "Rambling Possum", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    // An untapped mana source, so a mana payment would show in the footprint.
    scenario.add_basic_land(P1, ManaColor::Green);
    let mut runner = build_on_p1_turn(scenario);
    let main_phase = runner.state().clone();
    p0_answers_with_split_second_bolt(&mut runner, bolt);
    let under_bolt = runner.state().clone();
    assert_eq!(stack_ids(&under_bolt), [bolt]);

    let equip = GameAction::Equip {
        equipment_id: bonesplitter,
        target_id: bears,
    };
    let station = |creature_id| GameAction::ActivateStation {
        spacecraft_id: seedship,
        creature_id,
    };
    let saddle = |creature_ids| GameAction::SaddleMount {
        mount_id: possum,
        creature_ids,
    };
    // (card, activation from priority, prompt it opens, answer to that prompt)
    let rows = [
        ("Bonesplitter", equip.clone(), "EquipTarget", equip),
        (
            "Sledge-Class Seedship",
            station(None),
            "StationTarget",
            station(Some(bears)),
        ),
        (
            "Rambling Possum",
            saddle(vec![]),
            "SaddleMount",
            saddle(vec![bears]),
        ),
    ];

    let mut other_reasons = Vec::new();
    for (card, activate, prompt, answer) in rows {
        let mut refused = GameRunner::from_state(under_bolt.clone());
        let err = refused
            .act(activate.clone())
            .expect_err("a nonmana activation is refused under split second");
        if !is_split_second_refusal(&err) {
            other_reasons.push((card, err.to_string()));
        }
        assert_eq!(
            activation_footprint(refused.state()),
            activation_footprint(&under_bolt),
            "{card}"
        );

        let mut control = GameRunner::from_state(main_phase.clone());
        control.act(activate).unwrap();
        assert_eq!(control.waiting_for_kind(), prompt, "{card}");
        control.act(answer).unwrap();
        assert_eq!(control.state().stack.len(), 1, "{card}");
        control.resolve_top();
        let state = control.state();
        assert!(state.stack.is_empty(), "{card}");
        assert_p1_priority(state);
        match card {
            "Bonesplitter" => assert!(state.objects[&bears].attachments.contains(&bonesplitter)),
            "Sledge-Class Seedship" => {
                assert!(state.objects[&bears].tapped);
                assert_eq!(
                    state.objects[&seedship]
                        .counters(Reader::Outside)
                        .get(&CounterType::Generic("charge".to_string())),
                    Some(&2)
                );
            }
            _ => {
                assert!(state.objects[&bears].tapped);
                assert!(state.objects[&possum].is_saddled);
                assert_eq!(
                    state.objects[&possum].saddled_by,
                    [ObjectIncarnationRef::from_object(&state.objects[&bears])]
                );
            }
        }
    }
    assert!(
        other_reasons.is_empty(),
        "refused for a reason other than split second: {other_reasons:?}"
    );
}

/// CR 702.61a + CR 608.2n: a split-second spell is still on the stack while it
/// resolves, even though `resolve_top` pops it off `state.stack` into
/// `resolving_stack_entry` and it continues to resolve fully (CR 608.2m).
/// CR 608.2g + CR 702.61a: Electrodominance's resolution-time cast offer filters
/// out the hand spell while the prohibition holds; once it leaves the stack,
/// Bolt is castable again.
#[test]
fn samut_split_second_stops_casting_during_its_own_resolution() {
    let (scenario, samut, electro, bolt) = electro_board_with_samut();
    let mut runner = scenario.build();
    assert_eq!(runner.state().objects[&samut].owner, P1);
    assert_eq!(runner.state().objects[&samut].controller, P0);

    let paused = runner
        .cast(electro)
        .x(2)
        .target_player(P1)
        .commit()
        .stop_at_optional()
        .resolve();
    assert!(
        matches!(
            paused.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "expected OptionalEffectChoice, got {:?}",
        paused.final_waiting_for()
    );
    let state = runner.state();
    assert!(
        state.stack.is_empty(),
        "resolve_top popped Electrodominance off the stack"
    );
    let carrier = state
        .resolving_stack_entry
        .as_ref()
        .expect("Electrodominance is still resolving");
    assert_eq!(carrier.id, electro);
    assert!(matches!(carrier.kind, StackEntryKind::Spell { .. }));
    assert!(
        has_kw(state, electro, &Keyword::SplitSecond),
        "CR 702.61a: Samut still grants the resolving instant split second"
    );
    assert!(
        stack_has_split_second(state),
        "CR 702.61a + CR 608.2n: the resolving spell is still on the stack"
    );
    assert_eq!(state.objects[&bolt].zone, Zone::Hand);
    assert_eq!(life_of(state, P1), 18, "Electrodominance dealt 2 damage");

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the optional cast offer");
    assert!(
        !matches!(
            runner.state().waiting_for,
            WaitingFor::EffectZoneChoice { .. }
        ),
        "CR 608.2g + CR 702.61a: the offer filters Bolt out while split second is active"
    );
    assert!(runner.state().pending_cast.is_none());
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Hand);
    pass_priority_until(&mut runner, |state| {
        state.resolving_stack_entry.is_none()
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { player: P0 })
    });
    let state = runner.state();
    assert_eq!(state.objects[&electro].zone, Zone::Graveyard);
    assert_eq!(life_of(state, P1), 18);
    assert!(!stack_has_split_second(state));

    let outcome = runner.cast(bolt).target_player(P1).resolve();
    outcome.assert_life_delta(P1, -3);
    outcome.assert_zone(&[bolt], Zone::Graveyard);
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

/// CR 608.2g + CR 601.2a + CR 601.2i: without a split-second grant,
/// Electrodominance offers the Bolt in hand and the free cast completes during
/// its resolution. Bolt waits on the stack while the resolving spell continues
/// (CR 608.2g), then resolves for 3 damage, so P1 loses 2 + 3 = 5 life.
#[test]
fn electrodominance_without_samut_casts_bolt_during_resolution() {
    let (scenario, electro, bolt) = electro_board_without_samut();
    let mut runner = scenario.build();
    assert!(!stack_has_split_second(runner.state()));

    let paused = runner
        .cast(electro)
        .x(2)
        .target_player(P1)
        .commit()
        .stop_at_optional()
        .resolve();
    assert!(
        matches!(
            paused.final_waiting_for(),
            WaitingFor::OptionalEffectChoice { player: P0, .. }
        ),
        "expected OptionalEffectChoice, got {:?}",
        paused.final_waiting_for()
    );
    let state = runner.state();
    assert!(state.stack.is_empty());
    let carrier = state
        .resolving_stack_entry
        .as_ref()
        .expect("Electrodominance is still resolving");
    assert_eq!(carrier.id, electro);
    assert!(matches!(carrier.kind, StackEntryKind::Spell { .. }));
    assert_eq!(life_of(state, P1), 18);
    assert!(!stack_has_split_second(state));

    runner
        .act(GameAction::DecideOptionalEffect { accept: true })
        .expect("accept the optional cast offer");
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        zone,
        ..
    } = &runner.state().waiting_for
    else {
        panic!(
            "expected EffectZoneChoice, got {:?}",
            runner.state().waiting_for
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(cards, &[bolt]);
    assert_eq!(*zone, Zone::Hand);
    assert!(!stack_has_split_second(runner.state()));
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner
            .state()
            .resolving_stack_entry
            .as_ref()
            .map(|entry| entry.id),
        Some(electro)
    );
    assert_eq!(life_of(runner.state(), P1), 18);

    runner
        .act(GameAction::SelectCards { cards: vec![bolt] })
        .expect("select Bolt");
    assert!(
        matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { player: P0, .. }
        ),
        "expected Bolt target selection, got {:?}",
        runner.state().waiting_for
    );
    runner
        .act(GameAction::ChooseTarget {
            target: Some(TargetRef::Player(P1)),
        })
        .expect("Bolt targets P1");

    let state = runner.state();
    let entry = state
        .stack
        .iter()
        .find(|entry| entry.id == bolt)
        .expect("Bolt is a live spell on the stack while Electrodominance resolves");
    assert_eq!(entry.controller, P0);
    assert!(matches!(entry.kind, StackEntryKind::Spell { .. }));
    assert_eq!(life_of(state, P1), 18);
    assert!(!stack_has_split_second(state));

    pass_priority_until(&mut runner, |state| {
        state.stack.is_empty()
            && state.resolving_stack_entry.is_none()
            && matches!(state.waiting_for, WaitingFor::Priority { player: P0 })
    });
    let state = runner.state();
    assert_eq!(life_of(state, P1), 15, "total life loss is 2 + 3 = 5");
    assert_eq!(state.objects[&bolt].zone, Zone::Graveyard);
    assert_eq!(state.objects[&electro].zone, Zone::Graveyard);
    assert!(state.stack.is_empty());
    assert!(state.resolving_stack_entry.is_none());
    assert!(state.pending_cast.is_none());
    assert!(matches!(
        state.waiting_for,
        WaitingFor::Priority { player: P0 }
    ));
}

/// CR 109.5: "you" on Samut's static means its current controller. A saved
/// `EffectZoneChoice` prompt created while P1 controlled Samut is revalidated
/// at acceptance after the controller flips to P0: the resolving
/// Electrodominance now has split second (CR 702.61a + CR 608.2n), the stale
/// pick is rejected with no lingering permission, and Bolt can be cast once
/// Electrodominance leaves the stack.
#[test]
fn samut_split_second_rejects_a_stale_resolution_cast_pick() {
    let (scenario, samut, electro, bolt) = electro_board_with_samut();
    let mut runner = scenario.build();
    {
        let state = runner.state_mut();
        let samut_obj = state.objects.get_mut(&samut).unwrap();
        // CR 613.1b: `flush_layers` derives `controller` from
        // `base_controller.unwrap_or(owner)`, so the fixture moves both fields
        // (owner stays P1) for the flip to survive the layer pass.
        samut_obj.base_controller = Some(P1);
        samut_obj.controller = P1;
        mark_layers_full(state);
        flush_layers(state);
    }
    assert_eq!(runner.state().objects[&samut].owner, P1);
    assert_eq!(runner.state().objects[&samut].controller, P1);

    let paused = runner
        .cast(electro)
        .x(2)
        .target_player(P1)
        .commit()
        .accept_optional()
        .resolve();
    let WaitingFor::EffectZoneChoice {
        player,
        cards,
        zone,
        ..
    } = paused.final_waiting_for()
    else {
        panic!(
            "expected EffectZoneChoice, got {:?}",
            paused.final_waiting_for()
        );
    };
    assert_eq!(*player, P0);
    assert_eq!(cards, &[bolt]);
    assert_eq!(*zone, Zone::Hand);
    assert!(
        !stack_has_split_second(runner.state()),
        "CR 109.5: P1 controls Samut, so P0's Electrodominance has no split second"
    );
    assert!(runner.state().stack.is_empty());
    assert_eq!(
        runner
            .state()
            .resolving_stack_entry
            .as_ref()
            .map(|entry| entry.id),
        Some(electro)
    );

    {
        let state = runner.state_mut();
        let samut_obj = state.objects.get_mut(&samut).unwrap();
        // CR 613.1b: move the Layer-2 baseline with the live controller so the
        // flip survives `flush_layers` (owner stays P1).
        samut_obj.base_controller = Some(P0);
        samut_obj.controller = P0;
        mark_layers_full(state);
        flush_layers(state);
    }
    assert_eq!(runner.state().objects[&samut].owner, P1);
    assert_eq!(runner.state().objects[&samut].controller, P0);
    assert!(
        has_kw(runner.state(), electro, &Keyword::SplitSecond),
        "CR 109.5: the live grant now applies to the resolving spell"
    );
    assert!(
        stack_has_split_second(runner.state()),
        "CR 702.61a + CR 608.2n: the resolving spell counts while on the stack"
    );

    runner
        .act(GameAction::SelectCards { cards: vec![bolt] })
        .expect("clean rejection");
    assert!(runner.state().pending_cast.is_none());
    assert_eq!(runner.state().objects[&bolt].zone, Zone::Hand);
    assert!(runner.state().objects[&bolt].casting_permissions.is_empty());
    assert!(
        !runner.state().stack.iter().any(|entry| entry.id == bolt),
        "the rejected pick never reaches the stack"
    );
    pass_priority_until(&mut runner, |state| {
        state.resolving_stack_entry.is_none()
            && state.stack.is_empty()
            && matches!(state.waiting_for, WaitingFor::Priority { player: P0 })
    });
    let state = runner.state();
    assert_eq!(state.objects[&electro].zone, Zone::Graveyard);
    assert_eq!(state.objects[&bolt].zone, Zone::Hand);
    assert_eq!(life_of(state, P1), 18);
    assert!(!stack_has_split_second(state));

    let outcome = runner.cast(bolt).target_player(P1).resolve();
    outcome.assert_life_delta(P1, -3);
    outcome.assert_zone(&[bolt], Zone::Graveyard);
    assert!(outcome.state().stack.is_empty());
    assert!(matches!(
        outcome.final_waiting_for(),
        WaitingFor::Priority { .. }
    ));
}

/// CR 702.61a + CR 602.2b: older versions could open an activation's creature
/// prompt under split second, and a save keeps it. The restored prompt offers
/// no answer, refuses a submitted one before anything is paid, and can be
/// canceled. The control restores the same prompt without the Bolt.
#[test]
fn samut_split_second_leaves_only_cancel_on_a_saved_activation_prompt() {
    let db = crate::support::shared_card_db().expect("fixture database");
    let (mut scenario, _) = samut_board();
    let bolt = red_spell(&mut scenario, P0, BOLT, CoreType::Instant, &[]);
    seed_mana(&mut scenario, P0, &[ManaType::Red]);
    let copter = scenario.add_real_card(P1, "Smuggler's Copter", Zone::Battlefield, db);
    let bonesplitter = scenario.add_real_card(P1, "Bonesplitter", Zone::Battlefield, db);
    let seedship = scenario.add_real_card(P1, "Sledge-Class Seedship", Zone::Battlefield, db);
    let possum = scenario.add_real_card(P1, "Rambling Possum", Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    let mut runner = build_on_p1_turn(scenario);
    let main_phase = runner.state().clone();
    p0_answers_with_split_second_bolt(&mut runner, bolt);
    let under_bolt = runner.state().clone();

    let crew = |creature_ids| GameAction::CrewVehicle {
        vehicle_id: copter,
        creature_ids,
    };
    let saddle = |creature_ids| GameAction::SaddleMount {
        mount_id: possum,
        creature_ids,
    };
    let station = |creature_id| GameAction::ActivateStation {
        spacecraft_id: seedship,
        creature_id,
    };
    let equip = GameAction::Equip {
        equipment_id: bonesplitter,
        target_id: bears,
    };
    let restore = |board: &GameState, prompt: &WaitingFor| {
        let mut saved = serde_json::to_value(board).expect("save the game");
        saved["waiting_for"] = serde_json::to_value(prompt).expect("save the prompt");
        serde_json::from_value::<PersistedGameState>(saved)
            .expect("decode the save")
            .into_game_state()
            .expect("restore the save")
    };
    let issued = |state: &GameState| -> Vec<GameAction> {
        AiDecisionContract::issue(state, P1)
            .candidates
            .into_iter()
            .map(|candidate| candidate.action)
            .collect()
    };
    // Creatures the prompt itself lists, which is what a player's client shows.
    let listed = |state: &GameState| match &state.waiting_for {
        WaitingFor::CrewVehicle {
            eligible_creatures, ..
        }
        | WaitingFor::SaddleMount {
            eligible_creatures, ..
        }
        | WaitingFor::StationTarget {
            eligible_creatures, ..
        } => eligible_creatures.clone(),
        WaitingFor::EquipTarget { valid_targets, .. } => valid_targets.clone(),
        other => panic!("expected an activation prompt, got {other:?}"),
    };
    // Crew and saddle also list what each creature contributes.
    let contributed = |waiting_for: &WaitingFor| match waiting_for {
        WaitingFor::CrewVehicle { contributions, .. }
        | WaitingFor::SaddleMount { contributions, .. } => Some(contributions.len()),
        _ => None,
    };

    let mut still_offered = Vec::new();
    for (prompt_kind, activate, answer) in [
        ("CrewVehicle", crew(vec![]), crew(vec![bears])),
        ("SaddleMount", saddle(vec![]), saddle(vec![bears])),
        ("StationTarget", station(None), station(Some(bears))),
        ("EquipTarget", equip.clone(), equip),
    ] {
        let mut opener = GameRunner::from_state(main_phase.clone());
        opener.act(activate).unwrap();
        assert_eq!(opener.waiting_for_kind(), prompt_kind);
        let prompt = opener.state().waiting_for.clone();
        assert_ne!(contributed(&prompt), Some(0), "{prompt_kind}");

        let mut control = GameRunner::from_state(restore(&main_phase, &prompt));
        assert_eq!(control.state().waiting_for, prompt);
        assert!(issued(control.state()).contains(&answer), "{prompt_kind}");
        control.act(answer.clone()).unwrap();
        assert_eq!(control.state().stack.len(), 1, "{prompt_kind}");

        let mut legacy = GameRunner::from_state(restore(&under_bolt, &prompt));
        assert_eq!(legacy.waiting_for_kind(), prompt_kind);
        assert!(stack_has_split_second(legacy.state()));
        let offers = issued(legacy.state());
        let creatures = listed(legacy.state());
        assert_eq!(
            contributed(&legacy.state().waiting_for),
            contributed(&prompt).map(|_| 0),
            "{prompt_kind}"
        );
        let (viewer_actions, _, _) = legal_actions_for_viewer(legacy.state(), P1);
        assert!(viewer_actions.contains(&GameAction::CancelCast));
        assert!(!viewer_actions.contains(&answer), "{prompt_kind}");
        if offers != [GameAction::CancelCast] || !creatures.is_empty() {
            still_offered.push((prompt_kind, offers, creatures));
        }

        let before = activation_footprint(legacy.state());
        let err = legacy
            .act(answer)
            .expect_err("the saved activation can't be completed under split second");
        assert!(is_split_second_refusal(&err), "{prompt_kind}: {err:?}");
        assert_eq!(activation_footprint(legacy.state()), before);
        legacy.act(GameAction::CancelCast).unwrap();
        assert_p1_priority(legacy.state());
        assert_eq!(stack_ids(legacy.state()), [bolt], "{prompt_kind}");
        assert!(!legacy.state().objects[&bears].tapped);
    }
    assert!(
        still_offered.is_empty(),
        "answers offered under split second: {still_offered:?}"
    );
}

/// How a client answers a restored activation prompt when it only uses the
/// interaction opportunities the engine publishes.
fn typed_opportunity(state: &GameState) -> (InteractionOpportunity, InteractionAvailability) {
    let view = derive_viewer_interaction(state, &filter_state_for_viewer(state, P1), P1);
    assert!(view.can_submit);
    assert_eq!(view.opportunities.len(), 1, "{:?}", view.opportunities);
    let opportunity = view.opportunities.into_iter().next().unwrap();
    (opportunity, view.availability)
}

/// Saves `board` at `prompt`, loads it, and opens an interaction session.
fn reload_at_prompt(board: &GameState, prompt: &WaitingFor) -> GameState {
    let mut at_prompt = board.clone();
    at_prompt.waiting_for = prompt.clone();
    let saved = serde_json::to_string(&PersistedGameState::capture(at_prompt)).expect("save");
    let mut restored = serde_json::from_str::<PersistedGameState>(&saved)
        .expect("decode the save")
        .into_game_state()
        .expect("restore the save");
    bind_interaction_authority(
        &mut restored,
        InteractionSessionId("restored-activation-prompt".into()),
    )
    .expect("bind the restored game");
    restored
}

/// CR 702.61a + CR 602.2b: `activate` opens `prompt_kind` for P1's `source`.
/// Saved there and loaded, the prompt still publishes and accepts its creatures:
/// crew and saddle tap any number of them (CR 702.122a, CR 702.171a), so both can
/// pay even though either is enough; station taps one (CR 702.184a); equip taps
/// none.
/// With a split-second spell on the stack it publishes cancel and nothing else,
/// and that choice returns priority with nothing paid.
fn check_restored_prompt_on_typed_surface(
    source: &str,
    prompt_kind: &str,
    activate: impl Fn(ObjectId, ObjectId) -> GameAction,
) {
    let db = crate::support::shared_card_db().expect("fixture database");
    let (mut scenario, _) = samut_board();
    let bolt = red_spell(&mut scenario, P0, BOLT, CoreType::Instant, &[]);
    seed_mana(&mut scenario, P0, &[ManaType::Red]);
    let source = scenario.add_real_card(P1, source, Zone::Battlefield, db);
    let bears = scenario.add_real_card(P1, "Grizzly Bears", Zone::Battlefield, db);
    // Equip opens a prompt only when there is more than one creature to choose.
    let seer = scenario.add_real_card(P1, "Fathom Seer", Zone::Battlefield, db);
    let mut runner = build_on_p1_turn(scenario);
    let main_phase = runner.state().clone();
    p0_answers_with_split_second_bolt(&mut runner, bolt);
    let under_bolt = runner.state().clone();

    let mut opener = GameRunner::from_state(main_phase.clone());
    opener.act(activate(source, bears)).unwrap();
    assert_eq!(opener.waiting_for_kind(), prompt_kind);
    let prompt = opener.state().waiting_for.clone();

    // Legal: the creatures are published and accepted.
    let mut legal = reload_at_prompt(&main_phase, &prompt);
    assert_eq!(legal.waiting_for, prompt);
    let (opportunity, _) = typed_opportunity(&legal);
    let choice_for = |choices: &[InteractionChoice], creature: ObjectId| {
        choices
            .iter()
            .find(|choice| {
                choice.surfaces.iter().any(|surface| {
                    matches!(surface, InteractionPresentationSurface::Object { reference, .. }
                        if *reference == creature.0.to_string())
                })
            })
            .unwrap_or_else(|| panic!("{prompt_kind}: {creature:?} is not in {choices:?}"))
            .id
            .clone()
    };
    let (response, tapped) = match (prompt_kind, &opportunity.response) {
        (
            "CrewVehicle" | "SaddleMount",
            InteractionOpportunityResponse::Schema {
                spec: InteractionResponseSpec::Select { .. },
                candidates,
            },
        ) => (
            InteractionResponse::Select {
                choice_ids: vec![choice_for(candidates, bears), choice_for(candidates, seer)],
            },
            vec![bears, seer],
        ),
        (
            "StationTarget",
            InteractionOpportunityResponse::Schema {
                spec: InteractionResponseSpec::Select { .. },
                candidates,
            },
        ) => (
            InteractionResponse::Select {
                choice_ids: vec![choice_for(candidates, bears)],
            },
            vec![bears],
        ),
        ("EquipTarget", InteractionOpportunityResponse::ExactChoices { choices }) => (
            InteractionResponse::Choose {
                choice_id: choice_for(choices, bears),
            },
            vec![],
        ),
        (_, other) => panic!("{prompt_kind}: unexpected response {other:?}"),
    };
    submit_interaction(
        &mut legal,
        P1,
        InteractionSubmission {
            interaction_id: opportunity.interaction_id,
            response,
        },
    )
    .expect("a legal restored prompt accepts its creatures");
    assert_eq!(legal.stack.len(), 1);
    assert!(matches!(
        legal.stack.last().unwrap().kind,
        StackEntryKind::KeywordAction { .. }
    ));
    for creature in [bears, seer] {
        assert_eq!(
            legal.objects[&creature].tapped,
            tapped.contains(&creature),
            "{prompt_kind}: {creature:?}"
        );
    }
    assert_p1_priority(&legal);

    // Under split second: only cancel is published.
    let mut blocked = reload_at_prompt(&under_bolt, &prompt);
    assert!(stack_has_split_second(&blocked));
    assert_eq!(
        GameRunner::from_state(blocked.clone()).waiting_for_kind(),
        prompt_kind
    );
    let (opportunity, availability) = typed_opportunity(&blocked);
    assert_eq!(
        availability,
        InteractionAvailability::EscapeOnly {
            reason: InteractionReasonCode::CancelOnly
        },
        "{prompt_kind}: the restored prompt must publish a way out: {:?}",
        opportunity.response
    );
    let InteractionOpportunityResponse::ExactChoices { choices } = &opportunity.response else {
        panic!("{prompt_kind}: {:?}", opportunity.response);
    };
    let [cancel] = choices.as_slice() else {
        panic!("{prompt_kind}: expected only cancel, got {choices:?}");
    };
    assert!(cancel.surfaces.iter().any(|surface| matches!(
        surface,
        InteractionPresentationSurface::Action {
            code: InteractionActionCode::CancelCast,
            ..
        }
    )));

    let applied = submit_interaction(
        &mut blocked,
        P1,
        InteractionSubmission {
            interaction_id: opportunity.interaction_id,
            response: InteractionResponse::Choose {
                choice_id: cancel.id.clone(),
            },
        },
    )
    .expect("the published cancel is accepted");
    assert_eq!(applied.action, GameAction::CancelCast);
    // P1's priority, the stack, tapped permanents and mana are as before the prompt.
    assert_p1_priority(&blocked);
    assert_eq!(
        activation_footprint(&blocked),
        activation_footprint(&under_bolt),
        "{prompt_kind}"
    );
    assert_eq!(stack_ids(&blocked), [bolt]);
    assert!(stack_has_split_second(&blocked));
    assert!(!blocked.objects[&bears].tapped);
}

#[test]
fn split_second_crew_prompt_restores_to_cancel_on_the_typed_surface() {
    check_restored_prompt_on_typed_surface("Smuggler's Copter", "CrewVehicle", |vehicle_id, _| {
        GameAction::CrewVehicle {
            vehicle_id,
            creature_ids: vec![],
        }
    });
}

#[test]
fn split_second_saddle_prompt_restores_to_cancel_on_the_typed_surface() {
    check_restored_prompt_on_typed_surface("Rambling Possum", "SaddleMount", |mount_id, _| {
        GameAction::SaddleMount {
            mount_id,
            creature_ids: vec![],
        }
    });
}

#[test]
fn split_second_station_prompt_restores_to_cancel_on_the_typed_surface() {
    check_restored_prompt_on_typed_surface(
        "Sledge-Class Seedship",
        "StationTarget",
        |spacecraft_id, _| GameAction::ActivateStation {
            spacecraft_id,
            creature_id: None,
        },
    );
}

#[test]
fn split_second_equip_prompt_restores_to_cancel_on_the_typed_surface() {
    check_restored_prompt_on_typed_surface(
        "Bonesplitter",
        "EquipTarget",
        |equipment_id, target_id| GameAction::Equip {
            equipment_id,
            target_id,
        },
    );
}

fn add_firesong(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature_from_oracle(P0, "Firesong and Sunspeaker", 4, 6, FIRESONG)
        .as_legendary()
        .with_subtypes(vec!["Minotaur", "Cleric"])
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{R}{W}"))
        .id()
}

fn add_pestilent_spirit(scenario: &mut GameScenario) -> ObjectId {
    scenario
        .add_creature(P0, "Pestilent Spirit", 3, 2)
        .from_oracle_text_with_keywords(&["Menace", "Deathtouch"], PESTILENT_SPIRIT)
        .with_subtypes(vec!["Spirit"])
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{B}"))
        .id()
}

#[test]
fn printed_lifelink_grants_gain_life_when_qualifying_spells_deal_damage() {
    for (firesong, spell, ty, subtypes) in [
        (false, BOLT, CoreType::Instant, &[][..]),
        (true, BOLT, CoreType::Instant, &[][..]),
        (true, SPIKE, CoreType::Sorcery, &["Arcane"][..]),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = if firesong {
            add_firesong(&mut scenario)
        } else {
            scenario
                .add_creature_from_oracle(
                    P0,
                    "Heartflame Duelist",
                    3,
                    1,
                    "Instant and sorcery spells you control have lifelink.",
                )
                .with_subtypes(vec!["Human", "Knight"])
                .with_mana_cost(parse_mtgjson_mana_cost("{1}{W}"))
                .id()
        };
        let burn = red_spell(&mut scenario, P0, spell, ty, subtypes);
        seed_mana(&mut scenario, P0, &[ManaType::Red]);
        let mut runner = scenario.build();
        let cast = runner.cast(burn).target_player(P1).commit();
        assert_live_spell(cast.state(), burn, P0, ty);
        assert!(
            has_kw(cast.state(), burn, &Keyword::Lifelink),
            "{} from {}",
            spell.0,
            cast.state().objects[&source].name
        );
        // CR 702.15b: the spell's controller gains life as the spell deals damage.
        let outcome = cast.resolve();
        outcome.assert_life_delta(P1, -3);
        outcome.assert_life_delta(P0, 3);
        assert_resolved(&outcome, burn, Zone::Graveyard);
    }
}

fn add_dreadmaw(scenario: &mut GameScenario) -> ObjectId {
    scenario.add_creature_from_oracle(P1, "Colossal Dreadmaw", 6, 6, "Trample (This creature can deal excess combat damage to the player or planeswalker it's attacking.)")
        .with_subtypes(vec!["Dinosaur"])
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{G}{G}"))
        .id()
}

#[test]
fn pestilent_spirit_makes_damage_from_a_spell_lethal() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    add_pestilent_spirit(&mut scenario);
    let dreadmaw = add_dreadmaw(&mut scenario);
    let bolt = red_spell(&mut scenario, P0, BOLT, CoreType::Instant, &[]);
    seed_mana(&mut scenario, P0, &[ManaType::Red]);
    let mut runner = scenario.build();
    let cast = runner.cast(bolt).target_object(dreadmaw).commit();
    assert_live_spell(cast.state(), bolt, P0, CoreType::Instant);
    assert!(has_kw(cast.state(), bolt, &Keyword::Deathtouch));

    // CR 702.2b / CR 704.5h: 3 damage from the spell destroys the 6/6.
    let outcome = cast.resolve();
    assert!(outcome.events().iter().any(|event| matches!(event,
        GameEvent::DamageDealt { source_id, target: TargetRef::Object(target), amount: 3, .. }
            if *source_id == bolt && *target == dreadmaw)));
    outcome.assert_zone(&[dreadmaw], Zone::Graveyard);
    assert_resolved(&outcome, bolt, Zone::Graveyard);
}

#[test]
fn a_green_fight_spell_gets_no_firesong_lifelink_and_fighters_deal_the_damage() {
    for (add_source, keyword, granted) in [
        (
            add_firesong as fn(&mut GameScenario) -> ObjectId,
            Keyword::Lifelink,
            false,
        ),
        (add_pestilent_spirit, Keyword::Deathtouch, true),
    ] {
        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);
        let source = add_source(&mut scenario);
        let bears = scenario
            .add_creature(P0, "Grizzly Bears", 2, 2)
            .with_subtypes(vec!["Bear"])
            .with_mana_cost(parse_mtgjson_mana_cost("{1}{G}"))
            .id();
        let dreadmaw = add_dreadmaw(&mut scenario);
        let prey = scenario
            .add_spell_to_hand_from_oracle(P0, "Prey Upon", false, PREY_UPON)
            .with_mana_cost(parse_mtgjson_mana_cost("{G}"))
            .id();
        seed_mana(&mut scenario, P0, &[ManaType::Green]);
        let mut runner = scenario.build();
        let cast = runner
            .cast(prey)
            .target_objects(&[bears, dreadmaw])
            .commit();
        assert_live_spell(cast.state(), prey, P0, CoreType::Sorcery);
        assert_eq!(cast.state().objects[&prey].color, [ManaColor::Green]);
        assert_eq!(cast.state().objects[&source].zone, Zone::Battlefield);
        assert_static_keyword_grant(cast.state(), source, &keyword);
        assert_eq!(has_kw(cast.state(), prey, &keyword), granted);

        // CR 701.14a + CR 702.2b: each fighter deals damage equal to its
        // power, so deathtouch depends on the fighter that dealt the damage.
        let outcome = cast.resolve();
        outcome.assert_zone(&[bears], Zone::Graveyard);
        outcome.assert_zone(&[dreadmaw], Zone::Battlefield);
        assert_eq!(
            outcome.state().objects[&dreadmaw].damage_marked(Reader::Outside),
            2
        );
        assert!(outcome.events().iter().any(|event| matches!(event,
            GameEvent::DamageDealt { source_id, target: TargetRef::Object(target), amount: 2, .. }
                if *source_id == bears && *target == dreadmaw)));
        assert_resolved(&outcome, prey, Zone::Graveyard);
    }
}

#[test]
fn cast_through_time_exiles_a_spell_cast_from_its_controllers_hand() {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    scenario.add_creature_from_oracle(P0, "Cast Through Time", 0, 0,
        "Instant and sorcery spells you control have rebound. (Exile the spell as it resolves if you cast it from your hand. At the beginning of your next upkeep, you may cast that card from exile without paying its mana cost.)")
        .as_enchantment()
        .with_mana_cost(parse_mtgjson_mana_cost("{4}{U}{U}{U}"));
    let bolt = red_spell(&mut scenario, P0, BOLT, CoreType::Instant, &[]);
    seed_mana(&mut scenario, P0, &[ManaType::Red]);
    let mut runner = scenario.build();
    let cast = runner.cast(bolt).target_player(P1).commit();
    assert_live_spell(cast.state(), bolt, P0, CoreType::Instant);
    assert!(has_kw(cast.state(), bolt, &Keyword::Rebound));

    // CR 702.88a: resolution exiles the spell and arms its controller's recast.
    let outcome = cast.resolve();
    outcome.assert_life_delta(P1, -3);
    assert_resolved(&outcome, bolt, Zone::Exile);
    let [recast] = outcome.state().delayed_triggers.as_slice() else {
        panic!("expected one scheduled rebound recast");
    };
    assert_eq!(recast.source_id, bolt);
    assert_eq!(recast.controller, P0);
    assert!(matches!(
        recast.condition,
        DelayedTriggerCondition::AtNextPhaseForPlayer {
            phase: Phase::Upkeep,
            player: P0,
            ..
        }
    ));
}
