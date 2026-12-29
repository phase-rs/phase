//! CR 608.2d + CR 608.2h: a printed "Choose a color." reaches the grant that
//! follows it in the same resolution.
//!
//! Brave the Elements' chooser binds no source, so its answer lives only in
//! `GameState::named_color_this_resolution`. The effect the resolution creates
//! latches that answer when it is applied
//! (`effects/effect.rs::snapshot_transient_modifications` through
//! `choose::resolution_chosen_color`), for keyword grants and for "can't be
//! blocked by creatures of that color".
//!
//! Every card uses its verbatim Oracle text, and every color comes from a printed
//! mana cost.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::game::zones::move_to_zone;
use engine::types::ability::{ChoiceType, ChosenAttribute, TargetRef};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, ShardChoice, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::keywords::{HexproofFilter, Keyword, ProtectionTarget};
use engine::types::mana::{ManaColor, ManaCost, ManaCostShard, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

const VOLATILE_STORMDRAKE: &str = "Flying, hexproof from activated and triggered abilities\nWhen this creature enters, exchange control of this creature and target creature an opponent controls. If you do, you get {E}{E}{E}{E}, then sacrifice that creature unless you pay an amount of {E} equal to its mana value.";
const BALAN: &str = "First strike\nBalan has double strike as long as two or more Equipment are attached to it.\n{1}{W}: Attach all Equipment you control to Balan.";
const BRAVE_THE_ELEMENTS: &str = "Choose a color. White creatures you control gain protection from the chosen color until end of turn.";
const SKRELV: &str = "Toxic 1 (Players dealt combat damage by this creature also get a poison counter.)\nSkrelv can't block.\n{W/P}, {T}: Choose a color. Another target creature you control gains toxic 1 and hexproof from that color until end of turn. It can't be blocked by creatures of that color this turn. ({W/P} can be paid with either {W} or 2 life.)";

const AKROMAS_BLESSING: &str = "Choose a color. Creatures you control gain protection from the chosen color until end of turn.\nCycling {W} ({W}, Discard this card: Draw a card.)";
const REVERENT_MANTRA: &str = "You may exile a white card from your hand rather than pay this spell's mana cost.\nChoose a color. All creatures gain protection from the chosen color until end of turn.";
const PRISMATIC_BOON: &str =
    "Choose a color. X target creatures gain protection from the chosen color until end of turn.";
const BATHE_IN_LIGHT: &str = "Radiance — Choose a color. Target creature and each other creature that shares a color with it gain protection from the chosen color until end of turn.";
const AVEN_WARCRAFT: &str = "Creatures you control get +0/+2 until end of turn.\nThreshold — If there are seven or more cards in your graveyard, choose a color. Creatures you control also gain protection from the chosen color until end of turn.";
const GLORY: &str = "Flying\n{2}{W}: Choose a color. Creatures you control gain protection from the chosen color until end of turn. Activate only if this card is in your graveyard.";
const KABIRA_EVANGEL: &str = "Whenever this creature or another Ally you control enters, you may choose a color. If you do, Allies you control gain protection from the chosen color until end of turn.";
const MONDO_GECKO: &str = "{1}, Discard a card: Until end of turn, Mondo Gecko becomes the color of your choice and gains hexproof from that color.\nWhenever Mondo Gecko deals combat damage to a player, draw a card for each color among permanents you control.";
const FLOATING_SHIELD: &str = "Enchant creature\nAs this Aura enters, choose a color.\nEnchanted creature has protection from the chosen color. This effect doesn't remove this Aura.\nSacrifice this Aura: Target creature gains protection from the chosen color until end of turn.";
const SUNGOLD_SENTINEL: &str = "Whenever this creature enters or attacks, exile up to one target card from a graveyard.\nCoven — {1}{W}: Choose a color. This creature gains hexproof from that color until end of turn and can't be blocked by creatures of that color this turn. Activate only if you control three or more creatures with different powers.";

fn cost(generic: u32, shards: &[ManaCostShard]) -> ManaCost {
    ManaCost::Cost {
        shards: shards.to_vec(),
        generic,
    }
}

fn mana(kind: ManaType, count: usize) -> Vec<ManaUnit> {
    vec![ManaUnit::new(kind, ObjectId(0), false, vec![]); count]
}

/// Grizzly Bears {1}{G}: a vanilla creature that is not white.
fn grizzly_bears(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature(player, "Grizzly Bears", 2, 2)
        .with_mana_cost(cost(1, &[ManaCostShard::Green]))
        .id()
}

/// Savannah Lions {W}.
fn savannah_lions(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature(player, "Savannah Lions", 2, 1)
        .with_mana_cost(cost(0, &[ManaCostShard::White]))
        .id()
}

/// Goblin Piker {1}{R}.
fn goblin_piker(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature(player, "Goblin Piker", 2, 1)
        .with_mana_cost(cost(1, &[ManaCostShard::Red]))
        .id()
}

/// Merfolk of the Pearl Trident {U}.
fn pearl_merfolk(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_creature(player, "Merfolk of the Pearl Trident", 1, 1)
        .with_mana_cost(cost(0, &[ManaCostShard::Blue]))
        .id()
}

fn brave_in_hand(s: &mut GameScenario, player: PlayerId) -> ObjectId {
    s.add_spell_to_hand_from_oracle(player, "Brave the Elements", true, BRAVE_THE_ELEMENTS)
        .with_mana_cost(cost(0, &[ManaCostShard::White]))
        .id()
}

/// The answers a run gives to the prompts it meets.
struct Answers<'a> {
    color: &'a str,
    /// Per target slot, the first of these that is legal there.
    targets: &'a [ObjectId],
    accept: bool,
}

impl<'a> Answers<'a> {
    fn color(color: &'a str) -> Self {
        Self {
            color,
            targets: &[],
            accept: true,
        }
    }
}

/// Answers prompts and passes priority until `done`; returns how many color
/// prompts were answered.
fn drive_until(
    r: &mut GameRunner,
    answers: &Answers,
    mut done: impl FnMut(&GameRunner) -> bool,
) -> usize {
    let mut color_prompts = 0;
    for _ in 0..96 {
        if done(r) {
            return color_prompts;
        }
        let action = match &r.state().waiting_for {
            WaitingFor::Priority { .. } | WaitingFor::ManaPayment { .. } => {
                GameAction::PassPriority
            }
            WaitingFor::NamedChoice {
                choice_type: ChoiceType::Color { .. },
                ..
            } => {
                color_prompts += 1;
                GameAction::ChooseOption {
                    choice: answers.color.to_string(),
                }
            }
            WaitingFor::OptionalEffectChoice { .. } => GameAction::DecideOptionalEffect {
                accept: answers.accept,
            },
            WaitingFor::PhyrexianPayment { shards, .. } => GameAction::SubmitPhyrexianChoices {
                choices: vec![ShardChoice::PayMana; shards.len()],
            },
            WaitingFor::PayCost { choices, count, .. } => GameAction::SelectCards {
                cards: choices.iter().copied().take(*count).collect(),
            },
            WaitingFor::TargetSelection {
                target_slots,
                selection,
                ..
            }
            | WaitingFor::TriggerTargetSelection {
                target_slots,
                selection,
                ..
            } => {
                let legal = &target_slots[selection.current_slot].legal_targets;
                GameAction::ChooseTarget {
                    target: answers
                        .targets
                        .iter()
                        .map(|id| TargetRef::Object(*id))
                        .find(|target| legal.contains(target)),
                }
            }
            other => panic!("unexpected prompt: {other:?}"),
        };
        r.act(action).expect("legal action");
    }
    panic!("the run did not settle: {:?}", r.state().waiting_for);
}

/// Runs until the stack is empty, or until the player is asked to pay for an
/// "unless".
fn settle(r: &mut GameRunner, answers: &Answers) -> usize {
    drive_until(r, answers, |r| match r.state().waiting_for {
        WaitingFor::Priority { .. } => r.state().stack.is_empty(),
        WaitingFor::UnlessPayment { .. } => true,
        _ => false,
    })
}

fn activate(r: &mut GameRunner, source_id: ObjectId, ability_index: usize) {
    r.act(GameAction::ActivateAbility {
        source_id,
        ability_index,
        payment_mode: CastPaymentMode::Auto,
    })
    .expect("the ability can be activated");
}

/// Every protection an object has, so that an unresolved or a second one shows.
fn protections(r: &GameRunner, id: ObjectId) -> Vec<ProtectionTarget> {
    r.state().objects[&id]
        .keywords
        .iter()
        .filter_map(|keyword| match keyword {
            Keyword::Protection(from) => Some(from.clone()),
            _ => None,
        })
        .collect()
}

fn hexproofs(r: &GameRunner, id: ObjectId) -> Vec<HexproofFilter> {
    r.state().objects[&id]
        .keywords
        .iter()
        .filter_map(|keyword| match keyword {
            Keyword::HexproofFrom(from) => Some(from.clone()),
            _ => None,
        })
        .collect()
}

fn controller(r: &GameRunner, id: ObjectId) -> PlayerId {
    assert_eq!(r.state().objects[&id].zone, Zone::Battlefield);
    r.state().objects[&id].controller
}

// ---------------------------------------------------------------------------
// Volatile Stormdrake against Brave the Elements
// ---------------------------------------------------------------------------

struct Board {
    r: GameRunner,
    drake: ObjectId,
    balan: ObjectId,
    green: Option<ObjectId>,
    brave: ObjectId,
}

/// P0 has cast Volatile Stormdrake, which is on the stack. P1 controls the white
/// Balan and, unless Balan is alone, a green creature, and holds Brave the Elements.
fn stormdrake_on_the_stack(balan_alone: bool) -> Board {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let balan = s
        .add_creature_from_oracle(P1, "Balan, Wandering Knight", 3, 3, BALAN)
        .with_mana_cost(cost(2, &[ManaCostShard::White, ManaCostShard::White]))
        .id();
    let green = (!balan_alone).then(|| grizzly_bears(&mut s, P1));
    let drake = s
        .add_creature_to_hand_from_oracle(P0, "Volatile Stormdrake", 3, 2, VOLATILE_STORMDRAKE)
        .with_mana_cost(cost(1, &[ManaCostShard::Blue]))
        .id();
    let brave = brave_in_hand(&mut s, P1);
    s.with_mana_pool(P0, mana(ManaType::Blue, 2));
    s.with_mana_pool(P1, mana(ManaType::White, 1));
    let mut r = s.build();
    r.cast(drake).commit();
    assert_eq!(r.state().objects[&drake].zone, Zone::Stack);
    Board {
        r,
        drake,
        balan,
        green,
        brave,
    }
}

impl Board {
    /// Resolves Stormdrake and puts its enter trigger on the stack, targeting
    /// `target`.
    fn trigger_targeting(&mut self, target: ObjectId) {
        let drake = self.drake;
        drive_until(
            &mut self.r,
            &Answers {
                targets: &[target],
                ..Answers::color("Blue")
            },
            |r| {
                r.state().objects[&drake].zone == Zone::Battlefield
                    && matches!(r.state().waiting_for, WaitingFor::Priority { .. })
            },
        );
        let state = self.r.state();
        assert_eq!(state.stack.len(), 1, "the enter trigger is on the stack");
        let entry = state.stack.last().expect("the enter trigger");
        assert_eq!(entry.source_id, drake);
        assert_eq!(
            entry.ability().expect("a triggered ability").targets,
            vec![TargetRef::Object(target)]
        );
    }

    /// P1 casts Brave the Elements in response and it resolves, naming `color`.
    fn respond_with_brave(&mut self, color: &str) {
        let below = self.r.state().stack.len();
        assert!(below > 0, "there is something to respond to");
        let is_p1 = |r: &GameRunner| matches!(r.state().waiting_for, WaitingFor::Priority { player } if player == P1);
        drive_until(&mut self.r, &Answers::color(color), is_p1);
        assert_eq!(self.r.state().stack.len(), below);
        self.r.cast(self.brave).commit();
        assert_eq!(self.r.state().stack.len(), below + 1);
        let brave = self.brave;
        let prompts = drive_until(&mut self.r, &Answers::color(color), |r| {
            r.state().objects[&brave].zone == Zone::Graveyard
                && matches!(r.state().waiting_for, WaitingFor::Priority { .. })
        });
        assert_eq!(prompts, 1, "Brave the Elements asks for one color");
        assert_eq!(self.r.state().stack.len(), below);
    }

    fn energy(&self) -> u32 {
        self.r.state().players[0].energy
    }

    fn assert_exchanged_for(&self, given: ObjectId) {
        assert_eq!(controller(&self.r, given), P0);
        assert_eq!(controller(&self.r, self.drake), P1);
        assert_eq!(self.energy(), 4);
        assert!(
            matches!(
                self.r.state().waiting_for,
                WaitingFor::UnlessPayment { player: P0, .. }
            ),
            "{:?}",
            self.r.state().waiting_for
        );
    }

    fn assert_no_exchange(&self) {
        assert_eq!(controller(&self.r, self.balan), P1);
        assert_eq!(controller(&self.r, self.drake), P0);
        assert_eq!(self.energy(), 0);
        assert!(self.r.state().stack.is_empty());
    }
}

/// CR 702.16b + CR 608.2b: protection from blue makes Balan an illegal target of
/// the blue Stormdrake's ability, so the ability does nothing.
#[test]
fn naming_blue_in_response_to_the_trigger_stops_the_exchange() {
    let mut b = stormdrake_on_the_stack(false);
    b.trigger_targeting(b.balan);
    b.respond_with_brave("Blue");
    settle(&mut b.r, &Answers::color("Blue"));

    b.assert_no_exchange();
    assert_eq!(
        protections(&b.r, b.balan),
        vec![ProtectionTarget::Color(ManaColor::Blue)]
    );
}

/// The positive twin: protection from red doesn't stop a blue source.
#[test]
fn naming_red_in_response_to_the_trigger_does_not_stop_the_exchange() {
    let mut b = stormdrake_on_the_stack(false);
    b.trigger_targeting(b.balan);
    b.respond_with_brave("Red");
    settle(&mut b.r, &Answers::color("Red"));

    b.assert_exchanged_for(b.balan);
    assert_eq!(
        protections(&b.r, b.balan),
        vec![ProtectionTarget::Color(ManaColor::Red)]
    );
}

/// Brave the Elements protects only white creatures.
#[test]
fn a_green_creature_is_still_exchanged() {
    let mut b = stormdrake_on_the_stack(false);
    let green = b.green.expect("the green creature");
    b.trigger_targeting(green);
    b.respond_with_brave("Blue");
    settle(&mut b.r, &Answers::color("Blue"));

    b.assert_exchanged_for(green);
    assert_eq!(protections(&b.r, green), vec![]);
    assert_eq!(
        protections(&b.r, b.balan),
        vec![ProtectionTarget::Color(ManaColor::Blue)]
    );
}

/// CR 603.3d + CR 702.16b: with protection from blue already in place, Balan can't
/// be chosen when the enter trigger is put on the stack.
#[test]
fn naming_blue_in_response_to_the_spell_makes_the_white_creature_an_illegal_target() {
    let mut b = stormdrake_on_the_stack(false);
    let green = b.green.expect("the green creature");
    b.respond_with_brave("Blue");
    // Balan is preferred wherever it is legal.
    let answers = Answers {
        targets: &[b.balan, green],
        ..Answers::color("Blue")
    };
    settle(&mut b.r, &answers);
    b.assert_exchanged_for(green);
    assert_eq!(controller(&b.r, b.balan), P1);

    let mut alone = stormdrake_on_the_stack(true);
    alone.respond_with_brave("Blue");
    let answers = Answers {
        targets: &[alone.balan],
        ..Answers::color("Blue")
    };
    settle(&mut alone.r, &answers);
    alone.assert_no_exchange();
}

/// The positive twin: naming red leaves both creatures legal.
#[test]
fn naming_red_in_response_to_the_spell_leaves_both_creatures_legal() {
    let mut b = stormdrake_on_the_stack(false);
    b.respond_with_brave("Red");
    drive_until(&mut b.r, &Answers::color("Red"), |r| {
        matches!(
            r.state().waiting_for,
            WaitingFor::TriggerTargetSelection { .. }
        )
    });
    let WaitingFor::TriggerTargetSelection { target_slots, .. } = &b.r.state().waiting_for else {
        unreachable!("the run stopped at the target prompt");
    };
    let mut legal = target_slots[0].legal_targets.clone();
    legal.sort_by_key(|target| match target {
        TargetRef::Object(id) => id.0,
        TargetRef::Player(_) => u64::MAX,
    });
    assert_eq!(
        legal,
        vec![
            TargetRef::Object(b.balan),
            TargetRef::Object(b.green.expect("the green creature")),
        ]
    );
}

// ---------------------------------------------------------------------------
// "can't be blocked by creatures of that color"
// ---------------------------------------------------------------------------

/// Attacks P1 with `attacker` and stops where P1 declares blockers.
fn attack_with(r: &mut GameRunner, attacker: ObjectId) {
    r.advance_to_combat();
    r.declare_attackers(&[(attacker, AttackTarget::Player(P1))])
        .expect("the attack is legal");
    // With no legal blocker, the declaration is skipped and combat goes on.
    drive_until(r, &Answers::color("Blue"), |r| {
        r.state().phase != Phase::DeclareAttackers
    });
    assert!(
        matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { .. }),
        "at least one creature can block: {:?}",
        r.state().waiting_for
    );
}

/// CR 509.1b + CR 608.2h: Skrelv's target can't be blocked by blue creatures, and
/// can be blocked by any other.
#[test]
fn skrelv_stops_only_blockers_of_the_chosen_color() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let skrelv = s
        .add_creature_from_oracle(P0, "Skrelv, Defector Mite", 1, 1, SKRELV)
        .with_mana_cost(cost(0, &[ManaCostShard::White]))
        .id();
    let attacker = grizzly_bears(&mut s, P0);
    let red = goblin_piker(&mut s, P1);
    let blue = pearl_merfolk(&mut s, P1);
    s.with_mana_pool(P0, mana(ManaType::White, 1));
    let mut r = s.build();

    activate(&mut r, skrelv, 0);
    let prompts = settle(
        &mut r,
        &Answers {
            targets: &[attacker],
            ..Answers::color("Blue")
        },
    );
    assert_eq!(prompts, 1);

    attack_with(&mut r, attacker);
    assert!(
        r.declare_blockers(&[(blue, attacker)]).is_err(),
        "a blue creature can't block it"
    );
    r.declare_blockers(&[(red, attacker)])
        .expect("a red creature can block it");
    assert_eq!(
        hexproofs(&r, attacker),
        vec![HexproofFilter::Color(ManaColor::Blue)]
    );
}

/// CR 608.2h: each activation of Sungold Sentinel fixes its own color, so the
/// second leaves the first grant alone.
#[test]
fn sungold_sentinel_keeps_the_color_of_each_activation() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let sungold = s
        .add_creature_from_oracle(P0, "Sungold Sentinel", 3, 2, SUNGOLD_SENTINEL)
        .with_mana_cost(cost(1, &[ManaCostShard::White]))
        .id();
    // Coven: powers 3, 2 and 1.
    grizzly_bears(&mut s, P0);
    pearl_merfolk(&mut s, P0);
    let green = grizzly_bears(&mut s, P1);
    let red = goblin_piker(&mut s, P1);
    let blue = pearl_merfolk(&mut s, P1);
    s.with_mana_pool(P0, mana(ManaType::White, 4));
    let mut r = s.build();

    for color in ["Blue", "Red"] {
        activate(&mut r, sungold, 0);
        assert_eq!(settle(&mut r, &Answers::color(color)), 1);
    }

    attack_with(&mut r, sungold);
    for blocker in [blue, red] {
        assert!(r.declare_blockers(&[(blocker, sungold)]).is_err());
    }
    r.declare_blockers(&[(green, sungold)])
        .expect("a green creature can block it");
    assert_eq!(
        hexproofs(&r, sungold),
        vec![
            HexproofFilter::Color(ManaColor::Blue),
            HexproofFilter::Color(ManaColor::Red),
        ]
    );
}

// ---------------------------------------------------------------------------
// The rest of the class
// ---------------------------------------------------------------------------

/// Instants that print "Choose a color." and then grant protection from it. X is 1
/// where the spell has it.
///
/// Bathe in Light is asserted for its target only: "each other creature that shares
/// a color with it" isn't lowered yet (docs/parser-misparse-backlog.md).
#[test]
fn instants_grant_protection_from_the_color_they_ask_for() {
    let white = ManaCostShard::White;
    // Name, text, cost, and whether the opponent's creature gains it too.
    let cases = [
        (
            "Akroma's Blessing",
            AKROMAS_BLESSING,
            cost(2, &[white]),
            false,
        ),
        ("Reverent Mantra", REVERENT_MANTRA, cost(3, &[white]), true),
        (
            "Prismatic Boon",
            PRISMATIC_BOON,
            cost(0, &[ManaCostShard::X, white, ManaCostShard::Blue]),
            false,
        ),
        ("Bathe in Light", BATHE_IN_LIGHT, cost(1, &[white]), false),
    ];
    for (name, text, mana_cost, opponent_too) in cases {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let mine = grizzly_bears(&mut s, P0);
        let theirs = goblin_piker(&mut s, P1);
        let spell = s
            .add_spell_to_hand_from_oracle(P0, name, true, text)
            .with_mana_cost(mana_cost)
            .id();
        let mut pool = mana(ManaType::White, 4);
        pool.extend(mana(ManaType::Blue, 1));
        s.with_mana_pool(P0, pool);
        let mut r = s.build();
        r.cast(spell).x(1).target_object(mine).commit();
        let prompts = settle(
            &mut r,
            &Answers {
                targets: &[mine],
                ..Answers::color("Blue")
            },
        );

        let blue = vec![ProtectionTarget::Color(ManaColor::Blue)];
        assert_eq!(prompts, 1, "{name}");
        assert_eq!(protections(&r, mine), blue, "{name}");
        let expected = if opponent_too { blue } else { vec![] };
        assert_eq!(protections(&r, theirs), expected, "{name}");
    }
}

/// Aven Warcraft asks for a color only with seven cards in the graveyard.
#[test]
fn aven_warcraft_grants_protection_only_with_threshold() {
    for (cards, protection) in [
        (7, vec![ProtectionTarget::Color(ManaColor::Blue)]),
        (6, vec![]),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        s.with_graveyard(P0, &vec!["Plains"; cards]);
        let bears = grizzly_bears(&mut s, P0);
        let warcraft = s
            .add_spell_to_hand_from_oracle(P0, "Aven Warcraft", true, AVEN_WARCRAFT)
            .with_mana_cost(cost(2, &[ManaCostShard::White]))
            .id();
        s.with_mana_pool(P0, mana(ManaType::White, 3));
        let mut r = s.build();
        r.cast(warcraft).commit();
        let prompts = settle(&mut r, &Answers::color("Blue"));

        assert_eq!(prompts, protection.len(), "{cards} cards");
        assert_eq!(protections(&r, bears), protection, "{cards} cards");
        assert_eq!(
            r.state().objects[&bears].toughness(Reader::Outside),
            Some(4),
            "{cards} cards"
        );
    }
}

/// CR 608.2h: Glory's ability has no source-bound answer to read back, and each
/// activation keeps its own color.
#[test]
fn glory_keeps_the_color_of_each_activation() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let bears = grizzly_bears(&mut s, P0);
    let glory = s
        .add_creature_to_graveyard(P0, "Glory", 3, 3)
        .with_mana_cost(cost(3, &[ManaCostShard::White, ManaCostShard::White]))
        .from_oracle_text(GLORY)
        .id();
    s.with_mana_pool(P0, mana(ManaType::White, 6));
    let mut r = s.build();

    activate(&mut r, glory, 0);
    assert_eq!(settle(&mut r, &Answers::color("Blue")), 1);
    assert_eq!(
        protections(&r, bears),
        vec![ProtectionTarget::Color(ManaColor::Blue)]
    );
    activate(&mut r, glory, 0);
    assert_eq!(settle(&mut r, &Answers::color("Red")), 1);
    assert_eq!(
        protections(&r, bears),
        vec![
            ProtectionTarget::Color(ManaColor::Blue),
            ProtectionTarget::Color(ManaColor::Red),
        ]
    );
    assert!(
        !r.state().objects[&glory]
            .chosen_attributes
            .iter()
            .any(|attribute| matches!(attribute, ChosenAttribute::Color(_))),
        "the choice is not recorded on Glory"
    );
}

/// CR 608.2d: Kabira Evangel's controller may choose no color at all.
#[test]
fn kabira_evangel_grants_protection_only_if_a_color_is_chosen() {
    for (accept, protection) in [
        (true, vec![ProtectionTarget::Color(ManaColor::Blue)]),
        (false, vec![]),
    ] {
        let mut s = GameScenario::new();
        s.at_phase(Phase::PreCombatMain);
        let not_an_ally = savannah_lions(&mut s, P0);
        let kabira = s
            .add_creature_to_hand_from_oracle(P0, "Kabira Evangel", 2, 3, KABIRA_EVANGEL)
            .with_mana_cost(cost(2, &[ManaCostShard::White]))
            .with_subtypes(vec!["Human", "Cleric", "Ally"])
            .id();
        s.with_mana_pool(P0, mana(ManaType::White, 3));
        let mut r = s.build();
        r.cast(kabira).commit();
        let mut offers = 0;
        let prompts = drive_until(
            &mut r,
            &Answers {
                accept,
                ..Answers::color("Blue")
            },
            |r| {
                if matches!(
                    r.state().waiting_for,
                    WaitingFor::OptionalEffectChoice { .. }
                ) {
                    offers += 1;
                }
                r.state().stack.is_empty()
                    && matches!(r.state().waiting_for, WaitingFor::Priority { .. })
            },
        );

        assert_eq!(offers, 1, "the trigger offers the choice");
        assert_eq!(prompts, protection.len(), "accept: {accept}");
        assert_eq!(controller(&r, kabira), P0);
        assert_eq!(protections(&r, kabira), protection, "accept: {accept}");
        assert_eq!(protections(&r, not_an_ally), vec![], "accept: {accept}");
    }
}

/// Mondo Gecko's hexproof half. Its color change is S3 in
/// docs/parser-misparse-backlog.md and isn't asserted here.
#[test]
fn mondo_gecko_gains_hexproof_from_the_chosen_color() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let gecko = s
        .add_creature_from_oracle(P0, "Mondo Gecko", 2, 3, MONDO_GECKO)
        .with_mana_cost(cost(1, &[ManaCostShard::Blue, ManaCostShard::Blue]))
        .id();
    let discarded = s.add_card_to_hand(P0, "Plains");
    s.with_mana_pool(P0, mana(ManaType::Blue, 1));
    let mut r = s.build();
    activate(&mut r, gecko, 0);
    let prompts = settle(&mut r, &Answers::color("Red"));

    assert_eq!(prompts, 1);
    assert_eq!(r.state().objects[&discarded].zone, Zone::Graveyard);
    assert_eq!(
        hexproofs(&r, gecko),
        vec![HexproofFilter::Color(ManaColor::Red)]
    );
}

// ---------------------------------------------------------------------------
// A linked choice is not displaced by an unrelated one
// ---------------------------------------------------------------------------

/// CR 607.2d: Floating Shield's sacrifice ability reads the color chosen as the Aura
/// entered, not the one Brave the Elements named earlier in the turn.
#[test]
fn floating_shield_ignores_a_color_named_by_an_earlier_resolution() {
    let mut s = GameScenario::new();
    s.at_phase(Phase::PreCombatMain);
    let host = grizzly_bears(&mut s, P0);
    let recipient = goblin_piker(&mut s, P0);
    let white = savannah_lions(&mut s, P0);
    let shield = s
        .add_enchantment_from_oracle(P0, "Floating Shield", FLOATING_SHIELD)
        .with_subtypes(vec!["Aura"])
        .with_mana_cost(cost(2, &[ManaCostShard::White]))
        .from_oracle_text_with_keywords(&["Enchant"], FLOATING_SHIELD)
        .id();
    let brave = brave_in_hand(&mut s, P0);
    s.with_mana_pool(P0, mana(ManaType::White, 4));
    let mut r = s.build();
    move_to_zone(r.state_mut(), shield, Zone::Hand, &mut Vec::new());

    r.cast(shield).target_object(host).commit();
    assert_eq!(settle(&mut r, &Answers::color("Red")), 1);
    assert_eq!(
        protections(&r, host),
        vec![ProtectionTarget::Color(ManaColor::Red)]
    );

    r.cast(brave).commit();
    assert_eq!(settle(&mut r, &Answers::color("Blue")), 1);
    assert_eq!(
        protections(&r, white),
        vec![ProtectionTarget::Color(ManaColor::Blue)]
    );
    assert_eq!(
        r.state().named_color_this_resolution,
        Some(ManaColor::Blue),
        "the slot still holds the last resolution's answer"
    );

    activate(&mut r, shield, 0);
    let prompts = settle(
        &mut r,
        &Answers {
            targets: &[recipient],
            ..Answers::color("Green")
        },
    );
    assert_eq!(prompts, 0, "the linked ability asks for no color");
    assert_eq!(r.state().objects[&shield].zone, Zone::Graveyard);
    assert_eq!(
        protections(&r, recipient),
        vec![ProtectionTarget::Color(ManaColor::Red)]
    );
}
