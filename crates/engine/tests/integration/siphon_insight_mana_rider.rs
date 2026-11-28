//! Regression: the any-color / any-type mana rider that follows a cast grant —
//! "You may play the exiled card for as long as it remains exiled, and you may
//! spend mana as though it were mana of any color to cast that spell" (Siphon
//! Insight), "If you cast a spell this way, mana of any type can be spent to
//! cast it" (Bloodsoaked Insight) — is a payment concession that applies only
//! to mana spent casting through the granted permission (CR 609.4b; CR 118.14
//! says so for "mana of any type", the any-color rider names "that spell"),
//! not an effect of its own.
//!
//! Bug: the rider chunk reached the catch-all `SpendManaAsAnyColor` branch of
//! `lower_imperative_clause` and became a sibling `GenericEffect` with a bare
//! board-wide static. Two consequences, both measured before the fix:
//!
//!   * its "you may" was promoted to `AbilityDefinition.optional`, so the
//!     engine paused resolution with a `WaitingFor::OptionalEffectChoice` after
//!     the dig — a prompt for a choice the card never offers;
//!   * the granted permission was recorded with `mana_spend_permission: None`
//!     and no cast-time payment check consults the transient static, so the
//!     exiled card could not be paid for with off-color mana at all
//!     (`CastSpell` → `ActionNotAllowed("Cannot pay mana cost")`).
//!
//! Fix: `try_parse_mana_spend_rider` recognizes the rider and, when the clause
//! it follows grants a cast without a concession, emits it as
//! `PriorModifier::ManaSpendPermission` — folded onto that grant's
//! `mana_spend_permission` by `attach_mana_spend_permission_to_prior_cast_grant`.
//! Where the conjunct stays inside the grant's own sentence, the inline
//! recognizers gained the objects they were missing ("… to cast it", the
//! comma before "and mana of any …") — the sentence in Court of Locthwain's
//! text, which used to be swallowed by the catch-all with the grant.
//! Court's free pile grant is per-object, because the engine offers no election
//! between a free pile grant and a pile card's own cast-from-exile permission,
//! so the printed cap stays unenforced. It reads the pile as the trigger
//! latched it, so one resolution frees only the cards already linked when that
//! trigger resolved; a card the same resolution exiles is freed only by a later
//! trigger that latched it.
//! The tests drive the real resolution (`GameScenario` / `GameRunner` /
//! `GameAction`) end to end: no optional prompt, the recorded permission
//! carries the concession, and the granted card is actually cast with
//! off-color lands (or, for the monarch, for free).
//!
//! Payment: "any type" (CR 118.14) also covers colorless mana — a colored
//! mana may pay a `{C}` requirement through an any-type grant, never through
//! an any-color one (CR 106.1a vs CR 106.1b). `ManaSpendPermission::
//! allows_payment_as` is the one projection every payment path reads; before
//! it, both permissions collapsed to "any color" and `{C}` stayed unpayable.
//!
//! Every real card is input by its card-data Oracle text verbatim and its
//! printed cost/type line. The grant spell's own cost is paid from dedicated
//! lands floated into the pool before the cast, so the lands the tests measure
//! stay untapped for the granted card.

use engine::ai_support::legal_actions;
use engine::game::derived_views::derive_views;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::ability::{CastingPermission, ManaSpendPermission, TargetRef};
use engine::types::actions::GameAction;
use engine::types::card_type::Supertype;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType};
use engine::types::phase::Phase;
use engine::types::zones::Zone;
use engine::types::ObjectId;

/// Siphon Insight, card-data text verbatim (single-faced Instant). The
/// trailing keyword line is part of the card; the scenario's keyword router
/// extracts it from the exact text, so it must not be omitted.
const SIPHON_INSIGHT: &str = "Look at the top two cards of target opponent's library. Exile one of \
them face down and put the other on the bottom of that library. You may play the exiled card for as \
long as it remains exiled, and you may spend mana as though it were mana of any color to cast that \
spell.\nFlashback {1}{U}{B}";

const MATTER_RESHAPER_ORACLE: &str = "({C} represents colorless mana.)\n\
When this creature dies, reveal the top card of your library. You may put that card onto the battlefield \
if it's a permanent card with mana value 3 or less. Otherwise, put that card into your hand.";

/// Synthetic card with a fictional name: the fixture feeds the inline-conjunct
/// recognizer with Court of Locthwain's printed text, used for its inline "and
/// mana of any type can be spent to cast it" conjunct and, through
/// `COURT_OF_LOCTHWAIN` below, for the free-monarch cast tests. The card's free
/// pile grant is per-object, so `SHARED_BUDGET_PILE_ELECTION_GAP` does not fire
/// for it: the engine offers no election between a free pile grant and a pile
/// card's own cast-from-exile permission.
const INLINE_CONJUNCT_ORACLE: &str = COURT_OF_LOCTHWAIN;

/// The same printed text, as the Court's own card input for the free-monarch
/// cast tests (`court_of_locthwains_*`): its free pile grant is per-object and
/// reads the pile as the trigger latched it, so one resolution frees only the
/// cards already linked when that trigger resolved.
const COURT_OF_LOCTHWAIN: &str = "When this enchantment enters, you become the monarch.\n\
At the beginning of your upkeep, exile the top card of target opponent's library. You may play that \
card for as long as it remains exiled, and mana of any type can be spent to cast it. If you're the \
monarch, until end of turn, you may cast a spell from among cards exiled with this enchantment \
without paying its mana cost.";

const EVELYN_THE_COVETOUS: &str = "Flash\n\
Whenever Evelyn or another Vampire you control enters, exile the top card of each player's library \
with a collection counter on it.\n\
Once each turn, you may play a card from exile with a collection counter on it if it was exiled by an \
ability you controlled, and you may spend mana as though it were mana of any color to cast it.";

/// Vizier of the Menagerie, card-data text verbatim. The any-type concession is
/// its third line; the first two are real statics of the printed card.
const VIZIER_OF_THE_MENAGERIE: &str = "You may look at the top card of your library any time.\n\
You may cast creature spells from the top of your library.\n\
You can spend mana of any type to cast creature spells.";

/// Chromatic Orrery, card-data text verbatim. Its printed `{T}: Add
/// {C}{C}{C}{C}{C}` produces real colorless mana, so a control that wants only
/// its any-color static leaves it tapped.
const CHROMATIC_ORRERY: &str = "You may spend mana as though it were mana of any color.\n\
{T}: Add {C}{C}{C}{C}{C}.\n\
{5}, {T}: Draw a card for each color among permanents you control.";

/// Bloodsoaked Insight, card-data front-face text verbatim (modal DFC; these
/// tests use the sorcery face). The printed cost-reduction line is part of the
/// card and the parser lowers it to a static.
const BLOODSOAKED_INSIGHT: &str = "This spell costs {1} less to cast for each 1 life your opponents \
have lost this turn.\nTarget opponent exiles the top three cards of their library. Until the end of \
your next turn, you may play those cards. If you cast a spell this way, mana of any type can be spent \
to cast it.";

/// Printed mana cost from card data — the file's single authority for each real
/// card's cost, so the fixture and the assertion can never disagree.
fn printed_cost(name: &str) -> ManaCost {
    match name {
        // Siphon Insight: {U}{B}
        "Siphon Insight" => ManaCost::Cost {
            shards: vec![ManaCostShard::Blue, ManaCostShard::Black],
            generic: 0,
        },
        // Bloodsoaked Insight: {5}{B/R}{B/R}
        "Bloodsoaked Insight" => ManaCost::Cost {
            shards: vec![ManaCostShard::BlackRed, ManaCostShard::BlackRed],
            generic: 5,
        },
        // Evelyn, the Covetous: {2}{U/B}{B}{B/R}
        "Evelyn, the Covetous" => ManaCost::Cost {
            shards: vec![
                ManaCostShard::BlueBlack,
                ManaCostShard::Black,
                ManaCostShard::BlackRed,
            ],
            generic: 2,
        },
        other => unreachable!("no printed cost in this file for {other}"),
    }
}

/// What the drive saw: every prompt kind it answered, in order, plus the cards
/// the dig offered. The prompt list is the reach guard — the dig step proves
/// the grant resolved — and the discriminator: pre-fix an
/// `OptionalEffectChoice` sat between the dig and the return to priority.
struct Drive {
    prompts: Vec<&'static str>,
    dug: Vec<ObjectId>,
}

/// Cast `spell` (its printed cost already floated into the pool) and resolve
/// it, answering only the prompts the card's own text calls for. Any other
/// prompt fails the test by name.
fn cast_and_resolve(runner: &mut GameRunner, spell: ObjectId) -> Drive {
    let card_id = runner.state().objects[&spell].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("CastSpell accepted");
    settle(runner)
}

/// Answer the prompts a resolving grant calls for until the stack is empty.
fn settle(runner: &mut GameRunner) -> Drive {
    let mut drive = Drive {
        prompts: Vec::new(),
        dug: Vec::new(),
    };
    for _ in 0..40 {
        match runner.state().waiting_for.clone() {
            WaitingFor::OrderTriggers { triggers, .. } => {
                drive.prompts.push("OrderTriggers");
                let order = (0..triggers.len()).collect();
                runner
                    .act(GameAction::OrderTriggers { order })
                    .expect("OrderTriggers accepted");
            }
            WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            } => {
                drive.prompts.push("TargetSelection");
                let choice = target_slots[selection.current_slot]
                    .legal_targets
                    .iter()
                    .find(|t| **t == TargetRef::Player(P1))
                    .cloned();
                runner
                    .act(GameAction::ChooseTarget { target: choice })
                    .expect("ChooseTarget accepted");
            }
            WaitingFor::DigChoice { cards, .. } => {
                drive.prompts.push("DigChoice");
                drive.dug = cards.clone();
                runner
                    .act(GameAction::SelectCards {
                        cards: vec![cards[0]],
                    })
                    .expect("SelectCards accepted");
            }
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    return drive;
                }
                drive.prompts.push("Priority");
                runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority accepted");
            }
            other => panic!("unexpected prompt while resolving the grant: {other:?}"),
        }
    }
    panic!("the grant never resolved back to an empty stack");
}

/// The concession every permission recorded on `card` carries. Exact: a
/// permission without one is reported as `None`, so a half-stamped card fails.
fn recorded_concessions(runner: &GameRunner, card: ObjectId) -> Vec<Option<ManaSpendPermission>> {
    runner.state().objects[&card]
        .casting_permissions
        .iter()
        .map(|permission| match permission {
            CastingPermission::ExileWithAltCost {
                mana_spend_permission,
                ..
            }
            | CastingPermission::PlayFromExile {
                mana_spend_permission,
                ..
            } => *mana_spend_permission,
            other => panic!("unexpected permission recorded on the granted card: {other:?}"),
        })
        .collect()
}

/// Cast the granted `card` from exile paying with the caster's lands and let
/// it resolve. Returns how many of `lands` ended tapped.
fn cast_granted_card(runner: &mut GameRunner, card: ObjectId, lands: &[ObjectId]) -> usize {
    assert!(
        legal_actions(runner.state()).iter().any(
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == card)
        ),
        "the granted card must be offered as a legal cast with off-color lands"
    );
    let card_id = runner.state().objects[&card].card_id;
    runner
        .act(GameAction::CastSpell {
            object_id: card,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("the granted card is cast with off-color lands");
    for _ in 0..10 {
        match runner.state().waiting_for.clone() {
            WaitingFor::Priority { .. } => {
                if runner.state().stack.is_empty() {
                    break;
                }
                runner
                    .act(GameAction::PassPriority)
                    .expect("PassPriority accepted");
            }
            other => panic!("unexpected prompt while the granted card resolves: {other:?}"),
        }
    }
    assert_eq!(
        runner.state().objects[&card].zone,
        Zone::Graveyard,
        "the granted sorcery resolved and went to its owner's graveyard"
    );
    lands
        .iter()
        .filter(|land| runner.state().objects[land].tapped)
        .count()
}

/// Tap each land for mana before a cast, so the pool — not the auto-tapper —
/// pays the spell's printed cost. `auto_tap_mana_sources_inner` plans against
/// the residual the pool cannot cover, so pre-floated mana is spent first and
/// lands the test measures for the granted card stay untapped.
fn float_mana(runner: &mut GameRunner, lands: &[ObjectId]) {
    for land in lands {
        runner
            .act(GameAction::ActivateAbility {
                source_id: *land,
                ability_index: 0,
                payment_mode: CastPaymentMode::Auto,
            })
            .expect("the land taps for mana");
    }
}

/// Write printed characteristics the `CardBuilder` surface cannot express:
/// supertypes/subtypes, and power/toughness on a card staged through the spell
/// builder. Both the live and printed type lines are written so a layer pass
/// keeps them.
fn set_printed_types(
    runner: &mut GameRunner,
    card: ObjectId,
    supertypes: &[Supertype],
    subtypes: &[&str],
    power_toughness: Option<(i32, i32)>,
) {
    let object = runner
        .state_mut()
        .objects
        .get_mut(&card)
        .expect("fixture card exists");
    for supertype in supertypes {
        if !object.card_types.supertypes.contains(supertype) {
            object.card_types.supertypes.push(*supertype);
        }
    }
    for subtype in subtypes {
        if !object
            .card_types
            .subtypes
            .iter()
            .any(|existing| existing.as_str() == *subtype)
        {
            object.card_types.subtypes.push((*subtype).to_string());
        }
    }
    object.base_card_types = object.card_types.clone();
    if let Some((power, toughness)) = power_toughness {
        object.power = Some(power);
        object.toughness = Some(toughness);
        object.base_power = Some(power);
        object.base_toughness = Some(toughness);
    }
}

/// Siphon Insight: ", and you may spend mana as though it were mana of any
/// color to cast that spell" — the conjunct form, on a `CastFromZone` grant.
#[test]
fn siphon_insights_any_color_rider_is_scoped_to_the_exiled_card_and_asks_nothing() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    // P1's library, top first: a {G} sorcery over a filler card.
    let filler = scenario.add_card_to_library_top(P1, "Filler");
    let green = {
        let mut b = scenario.add_spell_to_library_top(P1, "Green Sorcery", false);
        b.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        });
        b.id()
    };
    // The granted {G} card is paid with Swamps. Siphon's own printed {U}{B} is
    // floated from separate lands first, so both Swamps stay untapped.
    let swamps = [
        scenario.add_basic_land(P0, ManaColor::Black),
        scenario.add_basic_land(P0, ManaColor::Black),
    ];
    let siphon_mana = [
        scenario.add_basic_land(P0, ManaColor::Blue),
        scenario.add_basic_land(P0, ManaColor::Black),
    ];
    let siphon = {
        let mut b =
            scenario.add_spell_to_hand_from_oracle(P0, "Siphon Insight", true, SIPHON_INSIGHT);
        b.with_mana_cost(printed_cost("Siphon Insight"));
        b.id()
    };
    let mut runner = scenario.build();
    float_mana(&mut runner, &siphon_mana);

    let drive = cast_and_resolve(&mut runner, siphon);

    // DISCRIMINATOR 1: the dig ran (reach guard) and NO optional-effect prompt
    // followed it. Pre-fix: ["Priority", "Priority", "DigChoice",
    // "OptionalEffectChoice"] — the last one panicked the drive by name.
    assert_eq!(
        drive.prompts,
        vec!["Priority", "Priority", "DigChoice"],
        "resolving Siphon Insight asks for the dig choice and nothing else"
    );
    assert_eq!(
        drive.dug,
        vec![green, filler],
        "the dig offered P1's top two cards"
    );
    assert_eq!(runner.state().objects[&green].zone, Zone::Exile);
    assert!(runner.state().objects[&green].face_down, "exiled face down");

    // DISCRIMINATOR 2: every permission recorded on the exiled card carries the
    // printed concession. Pre-fix both read `None`.
    assert_eq!(
        recorded_concessions(&runner, green),
        vec![
            Some(ManaSpendPermission::AnyColor),
            Some(ManaSpendPermission::AnyColor)
        ],
        "\"any color\" rides onto the granted permission as AnyColor"
    );

    // DISCRIMINATOR 3: the {G} card is cast with a Swamp. Pre-fix `CastSpell`
    // was refused with "Cannot pay mana cost".
    let tapped = cast_granted_card(&mut runner, green, &swamps);
    assert_eq!(tapped, 1, "exactly one Swamp paid for {{G}}");
}

/// Bloodsoaked Insight: "If you cast a spell this way, mana of any type can be
/// spent to cast it." — the separate-sentence form with the conditional
/// prefix, on a `GrantCastingPermission { PlayFromExile }` grant.
#[test]
fn bloodsoaked_insights_any_type_rider_is_scoped_to_the_exiled_cards() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let deep = scenario.add_card_to_library_top(P1, "Deep");
    let third = scenario.add_card_to_library_top(P1, "Third");
    let second = scenario.add_card_to_library_top(P1, "Second");
    let green = {
        let mut b = scenario.add_spell_to_library_top(P1, "Green Sorcery", false);
        b.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        });
        b.id()
    };
    let swamps = [
        scenario.add_basic_land(P0, ManaColor::Black),
        scenario.add_basic_land(P0, ManaColor::Black),
    ];
    // Bloodsoaked's printed cost is {5}{B/R}{B/R}: float seven Swamps' black
    // mana so its own cast leaves the Swamps above untapped for the granted
    // card (either color of the hybrid shards is payable with black).
    let payment_lands: Vec<_> = (0..7)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Black))
        .collect();
    let bloodsoaked = {
        let mut b = scenario.add_spell_to_hand_from_oracle(
            P0,
            "Bloodsoaked Insight",
            false,
            BLOODSOAKED_INSIGHT,
        );
        b.with_mana_cost(printed_cost("Bloodsoaked Insight"));
        b.id()
    };
    let mut runner = scenario.build();
    float_mana(&mut runner, &payment_lands);

    let drive = cast_and_resolve(&mut runner, bloodsoaked);
    assert_eq!(
        drive.prompts,
        vec!["Priority", "Priority"],
        "resolving Bloodsoaked Insight asks nothing"
    );
    for card in [green, second, third] {
        assert_eq!(
            runner.state().objects[&card].zone,
            Zone::Exile,
            "top three exiled"
        );
    }
    assert_eq!(
        runner.state().objects[&deep].zone,
        Zone::Library,
        "the fourth card stays"
    );

    assert_eq!(
        recorded_concessions(&runner, green),
        vec![Some(ManaSpendPermission::AnyTypeOrColor)],
        "\"any type\" rides onto the granted permission as AnyTypeOrColor"
    );

    let tapped = cast_granted_card(&mut runner, green, &swamps);
    assert_eq!(tapped, 1, "exactly one Swamp paid for {{G}}");
}

/// The inline conjunct "You may play that card for as long as it remains
/// exiled, and mana of any type can be spent to cast it." (CR 609.4b), fed with
/// Court of Locthwain's printed text. Its free pile grant is per-object, so
/// `SHARED_BUDGET_PILE_ELECTION_GAP` does not fire for it: this test pins only
/// the parser's inline-conjunct recognizer and the permission recorded on the
/// play grant through P0's own upkeep trigger.
/// Pre-fix the whole sentence was captured by the catch-all static and no
/// permission existed at all. The free-monarch cast of each pile card, and the
/// one-trigger boundary of the free pool, are pinned by the
/// `court_of_locthwains_*` tests below.
#[test]
fn inline_any_type_conjunct_records_the_concession_on_the_play_grant() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let deeper = scenario.add_card_to_library_top(P1, "Deeper");
    let green = {
        let mut b = scenario.add_spell_to_library_top(P1, "Green Sorcery", false);
        b.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        });
        b.id()
    };
    // P1 draws once while their turn is crossed: a filler on top keeps the
    // {G} card as P1's top card at P0's upkeep. P0 draws from filler too.
    let p1_draw = scenario.add_card_to_library_top(P1, "P1 Draw");
    for _ in 0..4 {
        scenario.add_card_to_library_top(P0, "P0 Filler");
    }
    let swamps = [
        scenario.add_basic_land(P0, ManaColor::Black),
        scenario.add_basic_land(P0, ManaColor::Black),
    ];
    let source = scenario
        .add_enchantment_from_oracle(P0, "Inline Conjunct Source", INLINE_CONJUNCT_ORACLE)
        .id();
    let mut runner = scenario.build();

    // Cross P1's turn into P0's next upkeep; the auto-advance stops at the
    // trigger's target prompt.
    runner.advance_to_phase(Phase::Upkeep);
    runner.advance_to_phase(Phase::PreCombatMain);
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P0, "back in P0's turn");
    assert_eq!(runner.state().phase, Phase::Upkeep);
    // Reach guard: the upkeep trigger is on the stack (its single legal player
    // target, P1, was announced on the way).
    assert_eq!(
        runner.state().stack.len(),
        1,
        "the upkeep trigger is waiting to resolve"
    );
    assert_eq!(runner.state().stack[0].source_id, source);

    let drive = settle(&mut runner);
    // DISCRIMINATOR: no prompt beyond passing priority. Pre-fix the swallowed
    // sentence surfaced an `OptionalEffectChoice` here.
    assert_eq!(
        drive.prompts,
        vec!["Priority", "Priority"],
        "resolving the trigger asks nothing"
    );
    assert_eq!(
        runner.state().objects[&p1_draw].zone,
        Zone::Hand,
        "P1 drew the filler"
    );
    assert_eq!(
        runner.state().objects[&green].zone,
        Zone::Exile,
        "top card exiled"
    );
    assert_eq!(runner.state().objects[&deeper].zone, Zone::Library);

    // The play grant carries the concession: this tail pins no other permission.
    assert_eq!(
        recorded_concessions(&runner, green)[0],
        Some(ManaSpendPermission::AnyTypeOrColor),
        "\"any type\" rides onto the granted permission"
    );
    // Move to P0's main phase and cast the {G} card with a Swamp.
    pass_priority_to(&mut runner, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    let untapped_before = swamps
        .iter()
        .filter(|land| !runner.state().objects[land].tapped)
        .count();
    assert_eq!(
        untapped_before, 2,
        "both Swamps untapped after P0's untap step"
    );
    let tapped = cast_granted_card(&mut runner, green, &swamps);
    assert_eq!(tapped, 1, "exactly one Swamp paid for {{G}}");
}

/// Court of Locthwain: "You may play that card for as long as it
/// remains exiled, and mana of any type can be spent to cast it." — the inline
/// conjunct with "… to cast it". Pre-fix the whole sentence was captured by the
/// catch-all static and no permission existed at all: the exiled card was never
/// offered ("won't even give me the option to pay to cast"). Driven through P0's
/// own upkeep so the trigger, its player target, the exile, the recorded
/// permission and the cast are all real. `monarch` exercises the card's other
/// half — "If you're the monarch, until end of turn, you may cast a spell from
/// among cards exiled with this enchantment without paying its mana cost" —
/// which the report also names ("as the monarch it should be free to cast").
fn court_of_locthwain(monarch: bool) {
    court_of_locthwain_with_older_link(monarch, false);
}

/// `older_link` pre-links a {G} card exiled by an EARLIER trigger to the Court.
fn court_of_locthwain_with_older_link(monarch: bool, older_link: bool) {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let deeper = scenario.add_card_to_library_top(P1, "Deeper");
    let green = {
        let mut b = scenario.add_spell_to_library_top(P1, "Green Sorcery", false);
        b.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        });
        b.id()
    };
    // P1 draws once while their turn is crossed: a filler on top keeps the
    // {G} card as P1's top card at P0's upkeep. P0 draws from filler too.
    let p1_draw = scenario.add_card_to_library_top(P1, "P1 Draw");
    for _ in 0..4 {
        scenario.add_card_to_library_top(P0, "P0 Filler");
    }
    let swamps = [
        scenario.add_basic_land(P0, ManaColor::Black),
        scenario.add_basic_land(P0, ManaColor::Black),
    ];
    let court = scenario
        .add_enchantment_from_oracle(P0, "Court of Locthwain", COURT_OF_LOCTHWAIN)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 2,
        })
        .id();
    let older = older_link.then(|| {
        let mut b = scenario.add_spell_to_exile(P0, "Older Sorcery", false);
        b.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        });
        b.id()
    });
    let mut runner = scenario.build();
    if let Some(older) = older {
        runner
            .state_mut()
            .exile_links
            .push(engine::types::game_state::ExileLink {
                exiled_id: older,
                source_id: court,
                kind: engine::types::game_state::ExileLinkKind::TrackedBySource,
                // CR 607.2a: no ability made this exile; the link only records
                // which Court card the older card is exiled with.
                supplier: None,
            });
    }
    if monarch {
        // Court's own ETB made its controller the monarch when it entered;
        // the enchantment starts on the battlefield here, so set the crown.
        runner.state_mut().monarch = Some(P0);
    }

    // Cross P1's turn into P0's next upkeep; the auto-advance stops at the
    // trigger's target prompt.
    runner.advance_to_phase(Phase::Upkeep);
    runner.advance_to_phase(Phase::PreCombatMain);
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P0, "back in P0's turn");
    assert_eq!(runner.state().phase, Phase::Upkeep);
    // Reach guard: the upkeep trigger is on the stack (its single legal player
    // target, P1, was announced on the way).
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Court's upkeep trigger is waiting to resolve"
    );
    assert_eq!(runner.state().stack[0].source_id, court);

    let drive = settle(&mut runner);
    // DISCRIMINATOR: no prompt beyond passing priority. Pre-fix the swallowed
    // sentence surfaced an `OptionalEffectChoice` here.
    assert_eq!(
        drive.prompts,
        vec!["Priority", "Priority"],
        "resolving the trigger asks nothing"
    );
    assert_eq!(
        runner.state().objects[&p1_draw].zone,
        Zone::Hand,
        "P1 drew the filler"
    );
    assert_eq!(
        runner.state().objects[&green].zone,
        Zone::Exile,
        "top card exiled"
    );
    assert_eq!(runner.state().objects[&deeper].zone, Zone::Library);

    // The paid permission carries the concession in both cases. As on main, the
    // monarch's free grant is a per-object permission on the cards the trigger
    // latched before this resolution, so the newly exiled card carries only the
    // paid permission here — a pre-existing gap relative to CR 607.2a, not a
    // rules claim. The free cast shows in the casts below, where no land is
    // tapped.
    assert_eq!(
        recorded_concessions(&runner, green),
        vec![Some(ManaSpendPermission::AnyTypeOrColor)],
        "\"any type\" rides onto the granted permission"
    );
    // Move to P0's main phase and cast the {G} card.
    runner.advance_to_phase(Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    let untapped_before = swamps
        .iter()
        .filter(|land| !runner.state().objects[land].tapped)
        .count();
    assert_eq!(
        untapped_before, 2,
        "both Swamps untapped after P0's untap step"
    );
    let tapped = cast_granted_card(&mut runner, green, &swamps);
    if monarch {
        assert_eq!(tapped, 0, "the monarch casts for free — no Swamp tapped");
    } else {
        assert_eq!(tapped, 1, "exactly one Swamp paid for {{G}}");
    }
    if let Some(older) = older {
        // CR 406.6: the monarch's window covers every card exiled with the
        // Court, including one linked before this trigger resolved.
        let tapped = cast_granted_card(&mut runner, older, &swamps);
        assert_eq!(
            tapped,
            usize::from(!monarch),
            "older linked card: free only for the monarch"
        );
    }
}

#[test]
fn court_of_locthwains_older_linked_card_is_free_for_the_monarch() {
    court_of_locthwain_with_older_link(true, true);
}

#[test]
fn court_of_locthwains_exiled_card_is_castable_with_any_mana() {
    court_of_locthwain(false);
}

#[test]
fn court_of_locthwains_exiled_card_is_free_for_the_monarch() {
    court_of_locthwain(true);
}

/// As on main, a free grant reads the pile as the trigger latched it
/// (CR 608.2h and CR 607.2a). With an older linked card and the newly exiled card both in reach, one
/// resolution of Court's upkeep trigger frees only the older card; the newly
/// exiled card is still offered at its normal cost. That is main's behaviour —
/// a pre-existing gap relative to CR 607.2a, with Court of Locthwain
/// unsupported and unclaimed — not a rules claim. `pass_priority_to` leaves
/// the upkeep without re-entering it, so exactly one trigger resolves (the
/// `court_of_locthwains_*` tests above use `advance_to_phase`, whose re-entry
/// resolves a second trigger and frees the newly exiled card through that
/// second latch).
#[test]
fn court_of_locthwains_one_resolution_frees_only_the_older_linked_card() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let deeper = scenario.add_card_to_library_top(P1, "Deeper");
    let green = {
        let mut b = scenario.add_spell_to_library_top(P1, "Green Sorcery", false);
        b.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        });
        b.id()
    };
    // P1 draws once while their turn is crossed: a filler on top keeps the
    // {G} card as P1's top card at P0's upkeep. P0 draws from filler too.
    let p1_draw = scenario.add_card_to_library_top(P1, "P1 Draw");
    for _ in 0..4 {
        scenario.add_card_to_library_top(P0, "P0 Filler");
    }
    let swamps = [
        scenario.add_basic_land(P0, ManaColor::Black),
        scenario.add_basic_land(P0, ManaColor::Black),
    ];
    let court = scenario
        .add_enchantment_from_oracle(P0, "Court of Locthwain", COURT_OF_LOCTHWAIN)
        .with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Black, ManaCostShard::Black],
            generic: 2,
        })
        .id();
    let older = {
        let mut b = scenario.add_spell_to_exile(P0, "Older Sorcery", false);
        b.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 0,
        });
        b.id()
    };
    let mut runner = scenario.build();
    runner
        .state_mut()
        .exile_links
        .push(engine::types::game_state::ExileLink {
            exiled_id: older,
            source_id: court,
            kind: engine::types::game_state::ExileLinkKind::TrackedBySource,
            // CR 607.2a: no ability made this exile; the link only records
            // which Court card the older card is exiled with.
            supplier: None,
        });
    runner.state_mut().monarch = Some(P0);

    // Cross P1's turn into P0's next upkeep; the auto-advance stops at the
    // trigger's target prompt.
    runner.advance_to_phase(Phase::Upkeep);
    runner.advance_to_phase(Phase::PreCombatMain);
    runner.advance_to_phase(Phase::Upkeep);
    assert_eq!(runner.state().active_player, P0, "back in P0's turn");
    assert_eq!(runner.state().phase, Phase::Upkeep);
    assert_eq!(
        runner.state().stack.len(),
        1,
        "Court's upkeep trigger is waiting to resolve"
    );
    assert_eq!(runner.state().stack[0].source_id, court);

    let drive = settle(&mut runner);
    assert_eq!(
        drive.prompts,
        vec!["Priority", "Priority"],
        "resolving the trigger asks nothing"
    );
    assert_eq!(runner.state().objects[&p1_draw].zone, Zone::Hand);
    assert_eq!(runner.state().objects[&green].zone, Zone::Exile);
    assert_eq!(runner.state().objects[&deeper].zone, Zone::Library);

    // Leave the upkeep by passing priority, never re-entering the step: only
    // the trigger above resolved, so only the older link was latched.
    pass_priority_to(&mut runner, Phase::PreCombatMain);
    assert_eq!(runner.state().active_player, P0);
    let untapped_before = swamps
        .iter()
        .filter(|land| !runner.state().objects[land].tapped)
        .count();
    assert_eq!(
        untapped_before, 2,
        "both Swamps untapped after P0's untap step"
    );

    let older_tapped = cast_granted_card(&mut runner, older, &swamps);
    let green_tapped = cast_granted_card(&mut runner, green, &swamps);
    // The COUNT is the discriminator: a second free cast in the same
    // resolution (the newly exiled card read as a live link) makes it two.
    assert_eq!(
        [older_tapped, green_tapped]
            .iter()
            .filter(|tapped| **tapped == 0)
            .count(),
        1,
        "one trigger resolution frees exactly one card"
    );
    assert_eq!(
        older_tapped, 0,
        "the older card, latched with the trigger, is free for the monarch"
    );
    assert_eq!(
        green_tapped, 1,
        "as on main, the card this resolution exiled is cast at its normal cost \
         (pre-existing gap vs CR 607.2a)"
    );
}

/// Pass priority with real actions until the game reaches `phase`. Not
/// `GameRunner::advance_to_phase`: that driver starts by re-entering the step the
/// game already sits in (`turns::auto_advance` runs the upkeep's beginning-of-step
/// triggers again), so after the upkeep trigger resolved it would put and
/// resolve a second one in the same upkeep, though CR 503.1a puts the abilities
/// that triggered at the beginning of the upkeep on the stack once, as the step begins.
fn pass_priority_to(runner: &mut GameRunner, phase: Phase) {
    for _ in 0..8 {
        if runner.state().phase == phase {
            return;
        }
        runner
            .act(GameAction::PassPriority)
            .expect("PassPriority accepted");
    }
    assert_eq!(
        runner.state().phase,
        phase,
        "priority passes reach {phase:?}"
    );
}

/// Exile a `{C}` spell from P1's library with `grant` and try to cast it from
/// Swamps (plus a Wastes played from hand when `wastes`). `grant` is paid by
/// dedicated lands floated into the pool at its printed cost, so the Swamps
/// measured below stay untapped for the granted card. `orrery` adds Chromatic
/// Orrery — a board-wide ANY-COLOR static that must not mask the any-type
/// concession elected with the grant — left tapped so its own `{T}: Add
/// {C}{C}{C}{C}{C}` cannot supply real colorless mana. `creature` makes the
/// exiled spell a real Matter Reshaper; `vizier_controller` adds Vizier's
/// creature-spell static under that player's control. Returns whether P0 can
/// cast it.
fn colorless_requirement_case(
    grant: &str,
    wastes: bool,
    orrery: bool,
    creature: bool,
    vizier_controller: Option<engine::types::player::PlayerId>,
    mode: CastPaymentMode,
) -> bool {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let (grant_text, expected, grant_payment_lands) = match grant {
        "Siphon Insight" => (
            SIPHON_INSIGHT,
            ManaSpendPermission::AnyColor,
            vec![
                scenario.add_basic_land(P0, ManaColor::Blue),
                scenario.add_basic_land(P0, ManaColor::Black),
            ],
        ),
        "Bloodsoaked Insight" => (
            BLOODSOAKED_INSIGHT,
            ManaSpendPermission::AnyTypeOrColor,
            (0..7)
                .map(|_| scenario.add_basic_land(P0, ManaColor::Black))
                .collect(),
        ),
        "Evelyn, the Covetous" => (
            EVELYN_THE_COVETOUS,
            ManaSpendPermission::AnyColor,
            (0..5)
                .map(|_| scenario.add_basic_land(P0, ManaColor::Black))
                .collect(),
        ),
        other => unreachable!("no such grant in this file: {other}"),
    };
    for name in ["Deep", "Third", "Second"] {
        scenario.add_card_to_library_top(P1, name);
    }
    // Evelyn exiles the top card of EACH library.
    scenario.add_card_to_library_top(P0, "Own Top");
    let colorless = {
        let name = if creature {
            "Matter Reshaper"
        } else {
            "Colorless Sorcery"
        };
        let mut b = scenario.add_spell_to_library_top(P1, name, false);
        if creature {
            b.as_creature();
            // Printed: Creature — Eldrazi, 3/2. Subtypes before the parse so
            // the Oracle face sees the real type line.
            b.with_subtypes(vec!["Eldrazi"]);
            b.from_oracle_text(MATTER_RESHAPER_ORACLE);
        }
        b.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Colorless],
            generic: if creature { 2 } else { 0 },
        });
        b.id()
    };
    if let Some(controller) = vizier_controller {
        let mut b = scenario.add_creature(controller, "Vizier of the Menagerie", 3, 4);
        b.with_subtypes(vec!["Snake", "Cleric"]);
        b.from_oracle_text(VIZIER_OF_THE_MENAGERIE);
        b.with_mana_cost(ManaCost::Cost {
            shards: vec![ManaCostShard::Green],
            generic: 3,
        });
    }
    let land_count = if creature { 3 } else { 2 };
    let mut lands: Vec<_> = (0..land_count)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Black))
        .collect();
    let wastes = wastes.then(|| {
        scenario
            .add_land_to_hand(P0, "Wastes")
            .from_oracle_text("{T}: Add {C}.")
            .id()
    });
    let expected_mana_amount = if creature { 3 } else { 1 };
    let orrery = orrery.then(|| {
        scenario
            .add_artifact_from_oracle(P0, "Chromatic Orrery", CHROMATIC_ORRERY)
            .with_mana_cost(ManaCost::generic(7))
            .id()
    });
    let spell = {
        if grant == "Evelyn, the Covetous" {
            // Printed: Legendary Creature — Vampire Rogue, 2/5.
            let mut b = scenario.add_creature_to_hand(P0, grant, 2, 5);
            b.with_subtypes(vec!["Vampire", "Rogue"]);
            b.from_oracle_text(grant_text);
            b.with_mana_cost(printed_cost(grant));
            b.id()
        } else {
            let mut b = scenario.add_spell_to_hand_from_oracle(
                P0,
                grant,
                grant == "Siphon Insight",
                grant_text,
            );
            b.with_mana_cost(printed_cost(grant));
            b.id()
        }
    };
    let mut runner = scenario.build();
    if grant == "Evelyn, the Covetous" {
        set_printed_types(&mut runner, spell, &[Supertype::Legendary], &[], None);
    }
    if creature {
        set_printed_types(&mut runner, colorless, &[], &[], Some((3, 2)));
    }
    if let Some(orrery) = orrery {
        // Its printed {T}: Add {C}{C}{C}{C}{C} would satisfy the {C}
        // requirement with real colorless mana and mask the
        // any-color-vs-any-type control; tap it so only its any-color static
        // is in play.
        set_printed_types(&mut runner, orrery, &[Supertype::Legendary], &[], None);
        runner
            .state_mut()
            .objects
            .get_mut(&orrery)
            .expect("Chromatic Orrery")
            .tapped = true;
    }
    if let Some(wastes) = wastes {
        // Printed: Basic Land. `add_land_to_hand` seeds only the core type.
        set_printed_types(&mut runner, wastes, &[Supertype::Basic], &[], None);
    }
    float_mana(&mut runner, &grant_payment_lands);
    cast_and_resolve(&mut runner, spell);
    // Reach guard: the {C} card is exiled and carries the printed concession.
    assert_eq!(runner.state().objects[&colorless].zone, Zone::Exile);
    assert_eq!(recorded_concessions(&runner, colorless)[0], Some(expected));

    if let Some(wastes) = wastes {
        let card_id = runner.state().objects[&wastes].card_id;
        runner
            .act(GameAction::PlayLand {
                object_id: wastes,
                card_id,
            })
            .expect("Wastes is played");
        lands.push(wastes);
    }
    let offered = legal_actions(runner.state()).iter().any(
        |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == colorless),
    );
    let card_id = runner.state().objects[&colorless].card_id;
    let cast = runner.act(GameAction::CastSpell {
        object_id: colorless,
        card_id,
        targets: vec![],
        payment_mode: mode,
    });
    if mode == CastPaymentMode::Manual && cast.is_ok() {
        // Pin mana one unit at a time. A pin records the chosen pool unit, but
        // the matcher may allocate it to a generic pip or to {C}. Vizier makes
        // either allocation legal for Matter Reshaper; three pins cover the
        // full cost regardless of which allocation the matcher chooses.
        assert!(matches!(
            runner.state().waiting_for,
            WaitingFor::ManaPayment { .. }
        ));
        if grant == "Siphon Insight" && creature && vizier_controller == Some(P0) {
            assert_eq!(
                engine::game::casting::cast_payment_mana_spend_permission(
                    runner.state(),
                    P0,
                    colorless,
                ),
                Some(ManaSpendPermission::AnyTypeOrColor),
                "the pending Siphon creature cast combines the any-color and any-type concessions"
            );
        }
        let pips_to_pin = if creature { 3 } else { 1 };
        for (index, land) in lands.iter().take(pips_to_pin).enumerate() {
            runner
                .act(GameAction::ActivateAbility {
                    source_id: *land,
                    ability_index: 0,
                    payment_mode: CastPaymentMode::Auto,
                })
                .expect("a Swamp taps for {B}");
            let pip_id = runner.state().players[0]
                .mana_pool
                .units()
                .find(|unit| unit.source_id == *land)
                .expect("this Swamp's black mana is in the pool")
                .pip_id;
            runner
                .act(GameAction::SpendPoolMana { pip_id })
                .expect("black mana is eligible for this spell's cost");

            if grant == "Siphon Insight" && creature && vizier_controller == Some(P0) {
                let state = runner.state();
                let pending = state
                    .pending_cast
                    .as_ref()
                    .expect("the Siphon creature cast remains pending during manual payment");
                assert_eq!(
                    pending.pinned_pool_units.len(),
                    index + 1,
                    "each manual pin is recorded on the pending cast"
                );

                let pool_units: Vec<_> = state.players[0].mana_pool.units().collect();
                assert_eq!(
                    pool_units.len(),
                    index + 1,
                    "the pool retains exactly the Swamp pips tapped so far"
                );
                assert!(
                    pool_units.iter().all(|unit| unit.color == ManaType::Black),
                    "each retained Swamp pip is black"
                );
                let mut pool_sources: Vec<_> =
                    pool_units.iter().map(|unit| unit.source_id).collect();
                let mut expected_sources: Vec<_> = lands.iter().take(index + 1).copied().collect();
                pool_sources.sort_unstable();
                expected_sources.sort_unstable();
                assert_eq!(
                    pool_sources, expected_sources,
                    "the retained pool pips come from the Swamps tapped so far"
                );

                let mut pinned_pips = pending.pinned_pool_units.clone();
                let mut pool_pips: Vec<_> = pool_units.iter().map(|unit| unit.pip_id).collect();
                pinned_pips.sort_unstable();
                pool_pips.sort_unstable();
                assert_eq!(
                    pinned_pips, pool_pips,
                    "the pending pins name exactly the retained Swamp pips"
                );

                if index == 2 {
                    assert_eq!(
                        engine::game::casting::cast_payment_mana_spend_permission(
                            state, P0, colorless,
                        ),
                        Some(ManaSpendPermission::AnyTypeOrColor),
                        "the combined permission remains active after the third pin"
                    );
                }
            }

            let remaining = derive_views(runner.state(), Some(P0)).pending_payment_remaining;
            if creature && index < 2 {
                let expected_alternatives = match index {
                    0 => vec![
                        ManaCost::generic(2),
                        ManaCost::Cost {
                            shards: vec![ManaCostShard::Colorless],
                            generic: 1,
                        },
                    ],
                    1 => vec![
                        ManaCost::generic(1),
                        ManaCost::Cost {
                            shards: vec![ManaCostShard::Colorless],
                            generic: 0,
                        },
                    ],
                    _ => unreachable!(),
                };
                assert!(
                    expected_alternatives
                        .iter()
                        .any(|expected| remaining.as_ref() == Some(expected)),
                    "after pin {}, expected one of {expected_alternatives:?}, got {remaining:?}",
                    index + 1,
                );
            } else if grant == "Siphon Insight" && creature && vizier_controller != Some(P0) {
                assert_eq!(
                    remaining,
                    Some(ManaCost::Cost {
                        shards: vec![ManaCostShard::Colorless],
                        generic: 0,
                    }),
                    "the any-color-only control leaves {{C}} unpaid after the generic pips are covered"
                );
                if vizier_controller == Some(P1) {
                    assert_eq!(
                        engine::game::casting::cast_payment_mana_spend_permission(
                            runner.state(),
                            P0,
                            colorless,
                        ),
                        Some(ManaSpendPermission::AnyColor),
                        "P1's Vizier does not grant P0 an any-type concession"
                    );
                }
                assert!(
                    !offered,
                    "Siphon's any-color permission cannot make this creature castable"
                );
                assert!(
                    runner.act(GameAction::PassPriority).is_err(),
                    "the manual any-color-only payment cannot finish while {{C}} is unpaid"
                );
                assert!(matches!(
                    runner.state().waiting_for,
                    WaitingFor::ManaPayment { player: P0, .. }
                ));
                assert_eq!(
                    runner
                        .state()
                        .pending_cast
                        .as_ref()
                        .map(|pending| pending.object_id),
                    Some(colorless),
                    "failed payment retains the pending cast"
                );
                assert_eq!(runner.state().objects[&colorless].zone, Zone::Exile);
                return false;
            } else {
                assert_eq!(
                    remaining,
                    Some(ManaCost::NoCost),
                    "the pinned black mana fully covers the cost after pin {}",
                    index + 1,
                );
            }
        }
        runner
            .act(GameAction::PassPriority)
            .expect("the pinned payment finishes the cast");
    }
    let on_stack = runner.state().objects[&colorless].zone == Zone::Stack;
    assert_eq!(
        offered, on_stack,
        "{grant}: the legal-action offer and the real cast agree"
    );
    if !on_stack {
        assert!(cast.is_err(), "{grant}: the refused cast reports an error");
        assert_eq!(runner.state().objects[&colorless].zone, Zone::Exile);
        return false;
    }
    let object = &runner.state().objects[&colorless];
    assert_eq!(
        object.mana_spent_to_cast_amount, expected_mana_amount,
        "the Swamps paid the {{C}} pip and any generic cost"
    );
    // CR 609.4b: the concession never changes what mana was actually spent.
    let black = expected_mana_amount - u32::from(wastes.is_some());
    assert_eq!(object.colors_spent_to_cast.black, black);
    let tapped: Vec<_> = lands
        .iter()
        .filter(|land| runner.state().objects[land].tapped)
        .copied()
        .collect();
    assert_eq!(tapped.len(), expected_mana_amount as usize);
    if let Some(wastes) = wastes {
        assert!(
            tapped.contains(&wastes),
            "the real colorless mana paid {{C}}"
        );
    }
    true
}

/// CR 118.14 + CR 106.1b: "mana of any type can be spent" pays `{C}` with a
/// Swamp — auto-pay and a manual pin alike, with or without a board-wide
/// any-color static beside it. Pre-fix both permissions projected to "any
/// color", which never pays `{C}`, so the cast was refused.
#[test]
fn any_type_rider_pays_a_colorless_requirement_with_colored_mana() {
    for mode in [CastPaymentMode::Auto, CastPaymentMode::Manual] {
        for orrery in [false, true] {
            assert!(
                colorless_requirement_case("Bloodsoaked Insight", false, orrery, false, None, mode,),
                "{mode:?}, Orrery={orrery}: the {{C}} card is cast with a Swamp"
            );
        }
    }
}

/// CR 609.4b + CR 106.1a: "as though it were mana of any color" does not reach
/// colorless — the `{C}` card is refused with only Swamps (Orrery, also any
/// color, changes nothing: the fixture leaves it tapped so its own colorless
/// mana cannot pay the pip) and cast once a Wastes supplies real `{C}`. The
/// half that keeps the any-type test above from passing on an engine that
/// lets any mana pay anything. Evelyn, the Covetous prints "any color" too;
/// her collection-counter grant used to be recorded as any type.
#[test]
fn any_color_rider_still_needs_real_colorless_mana() {
    for grant in ["Siphon Insight", "Evelyn, the Covetous"] {
        for orrery in [false, true] {
            assert!(
                !colorless_requirement_case(
                    grant,
                    false,
                    orrery,
                    false,
                    None,
                    CastPaymentMode::Auto,
                ),
                "{grant}, Orrery={orrery}: Swamps alone must not pay {{C}} under any color"
            );
        }
        assert!(
            colorless_requirement_case(grant, true, false, false, None, CastPaymentMode::Auto,),
            "{grant}: with a Wastes, the {{C}} card is cast"
        );
    }
}

/// CR 118.14 + CR 609.4b: Vizier of the Menagerie's STATIC "mana of any type"
/// concession pays a creature spell's `{C}` with a Swamp — and nothing else:
/// a `{C}` sorcery stays unpayable (the concession names creature spells), and
/// Chromatic Orrery's any-COLOR static never pays `{C}` (the Orrery stays
/// tapped, so its own colorless mana cannot supply the pip instead). Pre-fix
/// every static concession projected to "any color", so the creature was
/// refused too.
#[test]
fn vizier_static_any_type_pays_a_colorless_creature_spell() {
    for (vizier, orrery, creature, castable) in [
        (true, false, true, true),
        (true, false, false, false),
        (false, true, true, false),
    ] {
        let mut scenario = GameScenario::new_n_player(2, 42);
        scenario.at_phase(Phase::PreCombatMain);
        let swamp = scenario.add_basic_land(P0, ManaColor::Black);
        if vizier {
            let mut b = scenario.add_creature(P0, "Vizier of the Menagerie", 3, 4);
            b.with_subtypes(vec!["Snake", "Cleric"]);
            b.from_oracle_text(VIZIER_OF_THE_MENAGERIE);
            b.with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Green],
                generic: 3,
            });
        }
        let orrery_id = orrery.then(|| {
            scenario
                .add_artifact_from_oracle(P0, "Chromatic Orrery", CHROMATIC_ORRERY)
                .with_mana_cost(ManaCost::generic(7))
                .id()
        });
        let spell = {
            let mut b = scenario.add_spell_to_hand(P0, "Colorless Card", false);
            b.with_mana_cost(ManaCost::Cost {
                shards: vec![ManaCostShard::Colorless],
                generic: 0,
            });
            if creature {
                b.as_creature();
            }
            b.id()
        };
        let mut runner = scenario.build();
        if let Some(orrery) = orrery_id {
            // Its printed {T}: Add {C}{C}{C}{C}{C} would pay the {C} itself;
            // tap it so this row tests only the any-color static.
            set_printed_types(&mut runner, orrery, &[Supertype::Legendary], &[], None);
            runner
                .state_mut()
                .objects
                .get_mut(&orrery)
                .expect("Chromatic Orrery")
                .tapped = true;
        }
        let label = format!("Vizier={vizier}, Orrery={orrery}, creature={creature}");
        let offered = legal_actions(runner.state()).iter().any(
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
        );
        assert_eq!(offered, castable, "{label}: legal-action offer");
        let card_id = runner.state().objects[&spell].card_id;
        let cast = runner.act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        });
        assert_eq!(cast.is_ok(), castable, "{label}: the real cast");
        if castable {
            assert_eq!(runner.state().objects[&spell].zone, Zone::Stack);
            assert!(
                runner.state().objects[&swamp].tapped,
                "{label}: the Swamp paid {{C}}"
            );
            assert_eq!(
                runner.state().objects[&spell].colors_spent_to_cast.black,
                1,
                "CR 609.4b: the concession does not recolor the mana spent"
            );
        } else {
            assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
        }
    }
}

/// CR 609.4b: every concession in force applies to one payment. Siphon
/// Insight's grant is any COLOR, Vizier's static any TYPE for creature spells:
/// together a Swamp pays an exiled creature's `{C}`. (Without Vizier the same
/// cast is refused — `any_color_rider_still_needs_real_colorless_mana`.)
#[test]
fn a_static_any_type_concession_combines_with_an_any_color_grant() {
    for mode in [CastPaymentMode::Auto, CastPaymentMode::Manual] {
        assert!(colorless_requirement_case(
            "Siphon Insight",
            false,
            false,
            true,
            Some(P0),
            mode
        ));
        assert!(
            !colorless_requirement_case("Siphon Insight", false, false, true, None, mode),
            "without Vizier, Siphon's any-color permission cannot pay a creature's {{C}}"
        );
        assert!(
            !colorless_requirement_case("Siphon Insight", false, false, true, Some(P1), mode),
            "P1's Vizier cannot grant P0's spell an any-type concession"
        );
    }
}

/// North Star's line: a one-spell, mana-cost-only concession.
const NORTH_STAR: &str = "{4}, {T}: For one spell this turn, you may spend mana as though it were \
mana of any type to pay that spell's mana cost. (Additional costs are still paid normally.)";

/// North Star's concession covers ONE spell's mana cost; by CR 118.14 Swamps
/// could pay that spell's `{C}`. The clause is now the standalone concession
/// gap and grants nothing, so even the first `{C}` spell is refused, as are a
/// second one and a `{C}` activation — each checked through the legal-action
/// offer and the real action. Flip the first spell once North Star is
/// supported. This also held before the clause became a gap: the board-wide
/// static it used to lower to never reached a payment. The discriminating pin
/// is `standalone_mana_spend_concession_is_a_gap`.
#[test]
fn north_star_gap_grants_no_payment() {
    let mut scenario = GameScenario::new_n_player(2, 42);
    scenario.at_phase(Phase::PreCombatMain);
    let swamps: Vec<_> = (0..7)
        .map(|_| scenario.add_basic_land(P0, ManaColor::Black))
        .collect();
    let colorless_spells: Vec<_> = ["First Colorless Card", "Second Colorless Card"]
        .into_iter()
        .map(|name| {
            scenario
                .add_spell_to_hand(P0, name, false)
                .with_mana_cost(ManaCost::Cost {
                    shards: vec![ManaCostShard::Colorless],
                    generic: 0,
                })
                .id()
        })
        .collect();
    let engine_artifact = scenario
        .add_artifact_from_oracle(P0, "Colorless Engine", "{C}, {T}: You gain 1 life.")
        .id();
    let north_star = scenario
        .add_artifact_from_oracle(P0, "North Star", NORTH_STAR)
        .with_mana_cost(ManaCost::generic(4))
        .id();
    let mut runner = scenario.build();
    runner.activate(north_star, 0).resolve();
    // Reach guard: the ability was activated and resolved — North Star and
    // four Swamps are tapped, the stack is empty.
    assert!(runner.state().objects[&north_star].tapped);
    let tapped = swamps
        .iter()
        .filter(|swamp| runner.state().objects[swamp].tapped)
        .count();
    assert_eq!(tapped, 4, "North Star's {{4}} was paid");
    assert!(runner.state().stack.is_empty());

    for &spell in &colorless_spells {
        let offered = legal_actions(runner.state()).iter().any(
            |action| matches!(action, GameAction::CastSpell { object_id, .. } if *object_id == spell),
        );
        let card_id = runner.state().objects[&spell].card_id;
        let cast = runner.act(GameAction::CastSpell {
            object_id: spell,
            card_id,
            targets: vec![],
            payment_mode: CastPaymentMode::Auto,
        });
        assert!(!offered, "a {{C}} spell is not offered");
        assert!(cast.is_err(), "a {{C}} spell is refused");
        assert_eq!(runner.state().objects[&spell].zone, Zone::Hand);
    }
    let offered = legal_actions(runner.state()).iter().any(|action| {
        matches!(action, GameAction::ActivateAbility { source_id, .. } if *source_id == engine_artifact)
    });
    let activation = runner.act(GameAction::ActivateAbility {
        source_id: engine_artifact,
        ability_index: 0,
        payment_mode: CastPaymentMode::Auto,
    });
    assert!(!offered, "a {{C}} activation is not offered");
    assert!(activation.is_err(), "a {{C}} activation is refused");
}
