//! Breeches, Brazen Plunderer (issue #11621): "Whenever one or more Pirates you
//! control deal damage to your opponents, exile the top card of each of those
//! opponents' libraries. You may play those cards this turn, and you may spend mana
//! as though it were mana of any color to cast those spells."
//!
//! CR 603.2c: the trigger's event covers every opponent damaged at once, so one
//! ability exiles from each of them, and only from them.

use engine::game::casting::can_cast_object_now;
use engine::game::combat::AttackTarget;
use engine::game::engine::EngineError;
use engine::game::object_reads::Reader;
use engine::game::scenario::{CardBuilder, GameRunner, GameScenario, P0, P1};
use engine::game::scenario_db::GameScenarioDbExt;
use engine::game::zones::move_to_zone;
use engine::types::ability::{
    AbilityTag, CastingPermission, Duration, ManaSpendPermission, TargetRef,
};
use engine::types::actions::GameAction;
use engine::types::game_state::{CastPaymentMode, WaitingFor};
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaColor};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;
use engine::types::zones::Zone;

use crate::support::shared_card_db;

const P2: PlayerId = PlayerId(2);
const P3: PlayerId = PlayerId(3);

// Verbatim MTGJSON Oracle text (data/mtgjson/AtomicCards.json).
const BREECHES: &str = "Menace\nWhenever one or more Pirates you control deal damage to your \
opponents, exile the top card of each of those opponents' libraries. You may play those cards this \
turn, and you may spend mana as though it were mana of any color to cast those spells.\nPartner \
(You can have two commanders if both have partner.)";
const RECKLESS_LACKEY: &str = "First strike, haste\n{2}{R}, Sacrifice this creature: Draw a card \
and create a Treasure token. (It's an artifact with \"{T}, Sacrifice this token: Add one mana of \
any color.\")";
const LIGHTNING_BOLT: &str = "Lightning Bolt deals 3 damage to any target.";
const MATTER_RESHAPER: &str = "({C} represents colorless mana.)\nWhen this creature dies, reveal \
the top card of your library. You may put that card onto the battlefield if it's a permanent card \
with mana value 3 or less. Otherwise, put that card into your hand.";
const BONE_SPLINTERS: &str = "As an additional cost to cast this spell, sacrifice a creature.\n\
Destroy target creature.";
const FIREBLAST: &str = "You may sacrifice two Mountains rather than pay this spell's mana cost.\n\
Fireblast deals 4 damage to any target.";

/// A game in P0's precombat main with Breeches on P0's battlefield. Every library
/// holds a second card, which only a second exile could reach, over filler for draw
/// steps; each test stages the top card it needs.
struct Table {
    scenario: GameScenario,
    breeches: ObjectId,
    seconds: Vec<ObjectId>,
}

impl Table {
    fn new(players: u8) -> Self {
        let mut scenario = GameScenario::new_n_player(players, 11_621);
        scenario.at_phase(Phase::PreCombatMain);
        let breeches = scenario
            .add_creature_from_oracle(P0, "Breeches, Brazen Plunderer", 3, 3, BREECHES)
            .as_legendary()
            .with_subtypes(vec!["Goblin", "Pirate"])
            .id();
        let seconds = (0..players)
            .map(|seat| {
                let player = PlayerId(seat);
                scenario.with_library_top(player, &["Filler"; 4]);
                scenario.add_card_to_library_top(player, "Second card")
            })
            .collect();
        Self {
            scenario,
            breeches,
            seconds,
        }
    }

    fn second(&self, player: PlayerId) -> ObjectId {
        self.seconds[usize::from(player.0)]
    }

    fn top(&mut self, player: PlayerId) -> ObjectId {
        self.scenario.add_card_to_library_top(player, "Top card")
    }

    fn pirate(&mut self) -> ObjectId {
        self.scenario
            .add_creature(P0, "Pirate", 2, 2)
            .with_subtypes(vec!["Pirate"])
            .id()
    }

    fn mountains(&mut self, player: PlayerId, count: usize) -> Vec<ObjectId> {
        (0..count)
            .map(|_| self.scenario.add_basic_land(player, ManaColor::Red))
            .collect()
    }

    fn top_creature(&mut self, player: PlayerId, name: &str, cost: &str) -> ObjectId {
        printed(
            self.scenario
                .add_creature_to_library_top(player, name, 3, 3),
            cost,
            "",
        )
    }

    fn top_bolt(&mut self, player: PlayerId) -> ObjectId {
        printed(
            self.scenario
                .add_spell_to_library_top(player, "Lightning Bolt", true),
            "{R}",
            LIGHTNING_BOLT,
        )
    }

    fn top_land(&mut self, player: PlayerId, name: &str) -> ObjectId {
        self.scenario
            .add_land_to_library_top(player, name)
            .as_basic()
            .with_subtypes(vec![name])
            .id()
    }
}

fn printed(mut card: CardBuilder<'_>, cost: &str, text: &str) -> ObjectId {
    card.from_oracle_text(text);
    card.with_mana_cost(parse_mtgjson_mana_cost(cost));
    card.id()
}

fn zone(runner: &GameRunner, id: ObjectId) -> Zone {
    runner.state().objects[&id].zone
}

/// Whether `id` sits in exile with exactly the permission Breeches grants P0.
fn exiled_with_grant(runner: &GameRunner, id: ObjectId) -> bool {
    let object = &runner.state().objects[&id];
    object.zone == Zone::Exile
        && matches!(
            object.casting_permissions.as_slice(),
            [CastingPermission::PlayFromExile {
                granted_to: P0,
                duration: Duration::UntilEndOfTurn,
                mana_spend_permission: Some(ManaSpendPermission::AnyColor),
                ..
            }]
        )
}

fn exiled(runner: &GameRunner) -> Vec<ObjectId> {
    let mut ids: Vec<_> = runner
        .state()
        .objects
        .values()
        .filter(|object| object.zone == Zone::Exile)
        .map(|object| object.id)
        .collect();
    ids.sort_unstable();
    ids
}

/// Every object that carries a play-from-exile permission.
fn granted(runner: &GameRunner) -> Vec<ObjectId> {
    runner
        .state()
        .objects
        .values()
        .filter(|object| {
            object
                .casting_permissions
                .iter()
                .any(|p| matches!(p, CastingPermission::PlayFromExile { .. }))
        })
        .map(|object| object.id)
        .collect()
}

fn triggers_of(runner: &GameRunner, source: ObjectId) -> Vec<ObjectId> {
    runner
        .state()
        .stack
        .iter()
        .filter(|entry| entry.source_id == source)
        .map(|entry| entry.id)
        .collect()
}

/// Take the no-op action at each prompt until `done`: pass, attack or block with
/// nothing.
fn drive(runner: &mut GameRunner, done: impl Fn(&GameRunner) -> bool) {
    for _ in 0..200 {
        if done(runner) {
            return;
        }
        let action = match &runner.state().waiting_for {
            WaitingFor::Priority { .. } => GameAction::PassPriority,
            WaitingFor::DeclareAttackers { .. } => GameAction::DeclareAttackers {
                attacks: vec![],
                bands: vec![],
            },
            WaitingFor::DeclareBlockers { .. } => GameAction::DeclareBlockers {
                assignments: vec![],
            },
            other => panic!("unexpected prompt: {other:?}"),
        };
        runner.act(action).expect("a no-op step is legal");
    }
    panic!("never reached: {:?}", runner.state().waiting_for);
}

fn has_priority(runner: &GameRunner, player: PlayerId) -> bool {
    runner.state().waiting_for == WaitingFor::Priority { player }
}

/// `player` holds priority in `phase` with an empty stack.
fn settled_in(runner: &GameRunner, phase: Phase, player: PlayerId) -> bool {
    runner.state().phase == phase && runner.state().stack.is_empty() && has_priority(runner, player)
}

/// Declare `attacks` and stop once Breeches's trigger is on the stack, alone.
fn attack_to_trigger(
    runner: &mut GameRunner,
    table: ObjectId,
    attacks: &[(ObjectId, AttackTarget)],
) {
    drive(runner, |r| {
        matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. })
    });
    runner.declare_attackers(attacks).expect("legal attack");
    drive(runner, |r| !r.state().stack.is_empty());
    assert_eq!(triggers_of(runner, table).len(), 1, "one trigger");
    assert_eq!(runner.state().stack.len(), 1, "and nothing else");
}

/// Resolve the stack, leaving P0 with priority in the same step.
fn resolve_trigger(runner: &mut GameRunner) {
    let phase = runner.state().phase;
    drive(runner, |r| r.state().stack.is_empty());
    assert!(
        settled_in(runner, phase, P0),
        "the trigger resolves with no prompt: {:?}",
        runner.state().waiting_for
    );
}

fn to_postcombat_main(runner: &mut GameRunner) {
    drive(runner, |r| settled_in(r, Phase::PostCombatMain, P0));
}

/// Attack, resolve the trigger, and give P0 priority in its postcombat main phase.
fn plunder(runner: &mut GameRunner, breeches: ObjectId, attacks: &[(ObjectId, AttackTarget)]) {
    attack_to_trigger(runner, breeches, attacks);
    resolve_trigger(runner);
    to_postcombat_main(runner);
}

fn cast_action(runner: &GameRunner, spell: ObjectId) -> GameAction {
    GameAction::CastSpell {
        object_id: spell,
        card_id: runner.state().objects[&spell].card_id,
        targets: vec![],
        payment_mode: CastPaymentMode::Auto,
    }
}

fn play_land_action(runner: &GameRunner, land: ObjectId) -> GameAction {
    GameAction::PlayLand {
        object_id: land,
        card_id: runner.state().objects[&land].card_id,
    }
}

fn untapped(runner: &GameRunner, lands: &[ObjectId]) -> usize {
    lands
        .iter()
        .filter(|id| {
            let land = &runner.state().objects[id];
            land.zone == Zone::Battlefield && !land.tapped
        })
        .count()
}

/// `EngineError` texts, variant included.
const CANT_PAY_MANA: &str = "Action not allowed: Cannot pay mana cost";
const CANT_PAY_ADDITIONAL: &str = "Action not allowed: Cannot pay required additional cost";
const SORCERY_TIMING: &str =
    "Action not allowed: Sorcery-speed spells can only be cast during main phases";
const NO_PERMISSION: &str = "Invalid action: Card is not in a castable zone";

/// Submit a cast of `spell`: it is refused with `expected`, and the card stays put.
fn assert_cast_refused(runner: &mut GameRunner, player: PlayerId, spell: ObjectId, expected: &str) {
    assert!(!can_cast_object_now(runner.state(), player, spell));
    let before = zone(runner, spell);
    let action = cast_action(runner, spell);
    let error = runner.act(action).expect_err("the cast must be refused");
    assert_eq!(error.to_string(), expected);
    assert_eq!(zone(runner, spell), before);
    assert!(has_priority(runner, player) && runner.state().stack.is_empty());
}

// ---------------------------------------------------------------------------
// Which opponents
// ---------------------------------------------------------------------------

/// Ruling: "You'll exile a card from each opponent who was dealt damage, not from
/// all of your opponents." Two Pirates hitting one player still exile one card.
#[test]
fn one_trigger_exiles_from_each_damaged_opponent_only() {
    let mut table = Table::new(4);
    let tops = [P0, P1, P2, P3].map(|player| table.top(player));
    let pirates = [table.pirate(), table.pirate(), table.pirate()];
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    attack_to_trigger(
        &mut runner,
        breeches,
        &[
            (pirates[0], AttackTarget::Player(P1)),
            (pirates[1], AttackTarget::Player(P2)),
            (pirates[2], AttackTarget::Player(P2)),
        ],
    );
    assert!(exiled(&runner).is_empty());
    resolve_trigger(&mut runner);

    assert!(exiled_with_grant(&runner, tops[1]));
    assert!(exiled_with_grant(&runner, tops[2]));
    assert_eq!(
        exiled(&runner),
        [tops[1], tops[2]],
        "one card from each damaged opponent; P0 and P3 keep theirs"
    );
    assert_eq!([P1, P2, P3].map(|p| runner.life(p)), [18, 16, 20]);
}

/// "Pirates you control": another creature's damage names no opponent.
#[test]
fn a_non_pirate_does_not_add_its_victim() {
    let mut table = Table::new(3);
    let [p1_top, p2_top] = [P1, P2].map(|player| table.top(player));
    let pirate = table.pirate();
    let bears = table.scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    attack_to_trigger(
        &mut runner,
        breeches,
        &[
            (pirate, AttackTarget::Player(P1)),
            (bears, AttackTarget::Player(P2)),
        ],
    );
    resolve_trigger(&mut runner);

    assert_eq!(runner.life(P2), 18, "the Bears did damage P2");
    assert!(exiled_with_grant(&runner, p1_top));
    assert_eq!(exiled(&runner), [p1_top]);
    assert_eq!(zone(&runner, p2_top), Zone::Library);
}

/// "Pirates YOU control": an opponent's Pirate damaging P0's opponents does nothing.
#[test]
fn an_opponents_pirate_does_not_trigger_breeches() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut table = Table::new(3);
    for player in [P0, P1, P2] {
        table.top(player);
    }
    let crew = table
        .scenario
        .add_real_card(P1, "Lightning-Rig Crew", Zone::Battlefield, db);
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    drive(&mut runner, |r| has_priority(r, P1));
    activate(&mut runner, crew);
    assert_eq!(
        triggers_of(&runner, crew).len(),
        1,
        "the ability is activated"
    );
    drive(&mut runner, |r| {
        r.state().stack.is_empty() || !triggers_of(r, breeches).is_empty()
    });

    assert_eq!([P0, P1, P2].map(|p| runner.life(p)), [19, 20, 19]);
    assert!(triggers_of(&runner, breeches).is_empty());
    assert!(exiled(&runner).is_empty());
}

/// "to your opponents": damage to a planeswalker an opponent controls is not damage
/// to that opponent.
#[test]
fn damage_to_an_opponents_planeswalker_does_not_name_that_opponent() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut table = Table::new(3);
    let [p1_top, p2_top] = [P1, P2].map(|player| table.top(player));
    let pirates = [table.pirate(), table.pirate()];
    let karn = table
        .scenario
        .add_real_card(P2, "Karn Liberated", Zone::Battlefield, db);
    let breeches = table.breeches;
    let mut runner = table.scenario.build();
    let loyalty = |r: &GameRunner| r.state().objects[&karn].loyalty(Reader::Outside);
    assert_eq!(loyalty(&runner), Some(6));

    attack_to_trigger(
        &mut runner,
        breeches,
        &[
            (pirates[0], AttackTarget::Player(P1)),
            (pirates[1], AttackTarget::Planeswalker(karn)),
        ],
    );
    resolve_trigger(&mut runner);

    assert_eq!(
        loyalty(&runner),
        Some(4),
        "the second Pirate did damage Karn"
    );
    assert!(exiled_with_grant(&runner, p1_top));
    assert_eq!(exiled(&runner), [p1_top]);
    assert_eq!(zone(&runner, p2_top), Zone::Library);
}

/// CR 510.4: first-strike and regular damage are separate events, so each trigger
/// names only the opponents of its own damage step.
#[test]
fn each_combat_damage_step_names_its_own_opponents() {
    let mut table = Table::new(3);
    let [p1_top, p2_top] = [P1, P2].map(|player| table.top(player));
    let lackey = table
        .scenario
        .add_creature_from_oracle(P0, "Reckless Lackey", 1, 2, RECKLESS_LACKEY)
        .with_subtypes(vec!["Goblin", "Pirate"])
        .id();
    let pirate = table.pirate();
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    attack_to_trigger(
        &mut runner,
        breeches,
        &[
            (lackey, AttackTarget::Player(P1)),
            (pirate, AttackTarget::Player(P2)),
        ],
    );
    assert_eq!([P1, P2].map(|p| runner.life(p)), [19, 20], "first strike");
    resolve_trigger(&mut runner);
    assert!(exiled_with_grant(&runner, p1_top));
    assert_eq!(exiled(&runner), [p1_top]);

    drive(&mut runner, |r| !r.state().stack.is_empty());
    assert_eq!(triggers_of(&runner, breeches).len(), 1);
    assert_eq!([P1, P2].map(|p| runner.life(p)), [19, 18], "regular damage");
    resolve_trigger(&mut runner);
    assert!(exiled_with_grant(&runner, p2_top));
    assert_eq!(
        exiled(&runner),
        [p1_top, p2_top],
        "P1 is not exiled from again for the damage of the earlier step"
    );
}

/// Malcolm's ruling on the same head: all damage counts, not just combat damage.
#[test]
fn noncombat_damage_names_every_damaged_opponent() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut table = Table::new(3);
    let tops = [P0, P1, P2].map(|player| table.top(player));
    let crew = table
        .scenario
        .add_real_card(P0, "Lightning-Rig Crew", Zone::Battlefield, db);
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    activate(&mut runner, crew);
    drive(&mut runner, |r| !triggers_of(r, breeches).is_empty());
    assert_eq!(triggers_of(&runner, breeches).len(), 1, "one trigger");
    assert_eq!([P0, P1, P2].map(|p| runner.life(p)), [20, 19, 19]);
    resolve_trigger(&mut runner);

    assert!(exiled_with_grant(&runner, tops[1]) && exiled_with_grant(&runner, tops[2]));
    assert_eq!(exiled(&runner), [tops[1], tops[2]]);
}

/// CR 109.2: "Pirates you control" means permanents. Magmakin Artillerist's cycling
/// trigger deals its damage from the graveyard, so no Pirate you control dealt it.
#[test]
fn a_cycled_pirate_card_does_not_trigger_breeches() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut table = Table::new(3);
    for player in [P1, P2] {
        table.top(player);
    }
    table.mountains(P0, 2);
    let artillerist = table
        .scenario
        .add_real_card(P0, "Magmakin Artillerist", Zone::Hand, db);
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    let ability_index = runner.state().objects[&artillerist]
        .abilities
        .iter()
        .position(|ability| ability.ability_tag == Some(AbilityTag::Cycling))
        .expect("synthesized cycling ability");
    runner
        .act(GameAction::ActivateAbility {
            source_id: artillerist,
            ability_index,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("cycle");
    drive(&mut runner, |r| {
        r.state().stack.is_empty() || !triggers_of(r, breeches).is_empty()
    });

    assert_eq!(zone(&runner, artillerist), Zone::Graveyard);
    assert_eq!([P0, P1, P2].map(|p| runner.life(p)), [20, 19, 19]);
    assert!(triggers_of(&runner, breeches).is_empty());
    assert!(exiled(&runner).is_empty());
}

/// Fanatical Firebrand is sacrificed to pay for its damage. It was a Pirate you
/// control as it left, so damaging an opponent counts and damaging you does not.
#[test]
fn a_sacrificed_pirate_names_only_a_damaged_opponent() {
    let db = shared_card_db().expect("integration card fixture must load");
    for (victim, triggers) in [(P1, true), (P0, false)] {
        let mut table = Table::new(3);
        let tops = [P0, P1, P2].map(|player| table.top(player));
        let firebrand =
            table
                .scenario
                .add_real_card(P0, "Fanatical Firebrand", Zone::Battlefield, db);
        let breeches = table.breeches;
        let mut runner = table.scenario.build();

        activate(&mut runner, firebrand);
        if matches!(
            runner.state().waiting_for,
            WaitingFor::TargetSelection { .. }
        ) {
            runner
                .act(GameAction::ChooseTarget {
                    target: Some(TargetRef::Player(victim)),
                })
                .expect("target a player");
        }
        drive(&mut runner, |r| {
            r.state().stack.is_empty() || !triggers_of(r, breeches).is_empty()
        });

        assert_eq!(zone(&runner, firebrand), Zone::Graveyard);
        assert_eq!(runner.life(victim), 19, "the damage was dealt");
        assert_eq!(triggers_of(&runner, breeches).len(), usize::from(triggers));
        if triggers {
            resolve_trigger(&mut runner);
            assert!(exiled_with_grant(&runner, tops[1]));
            assert_eq!(exiled(&runner), [tops[1]]);
        } else {
            assert!(exiled(&runner).is_empty());
        }
    }
}

/// CR 707.10: a copy of the trigger names the same opponents as the original.
#[test]
fn a_copied_trigger_names_the_same_opponents() {
    let db = shared_card_db().expect("integration card fixture must load");
    let mut table = Table::new(4);
    let tops = [P1, P2, P3].map(|player| table.top(player));
    let seconds = [P1, P2].map(|player| table.second(player));
    let pirates = [table.pirate(), table.pirate()];
    table.mountains(P0, 2);
    let resonator = table
        .scenario
        .add_real_card(P0, "Strionic Resonator", Zone::Battlefield, db);
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    attack_to_trigger(
        &mut runner,
        breeches,
        &[
            (pirates[0], AttackTarget::Player(P1)),
            (pirates[1], AttackTarget::Player(P2)),
        ],
    );
    let trigger = triggers_of(&runner, breeches)[0];
    activate(&mut runner, resonator);
    if matches!(
        runner.state().waiting_for,
        WaitingFor::TargetSelection { .. }
    ) {
        runner
            .act(GameAction::ChooseTarget {
                target: Some(TargetRef::Object(trigger)),
            })
            .expect("target the trigger");
    }
    assert_eq!(triggers_of(&runner, resonator).len(), 1);
    drive(&mut runner, |r| triggers_of(r, resonator).is_empty());
    assert_eq!(triggers_of(&runner, breeches).len(), 2, "trigger and copy");
    resolve_trigger(&mut runner);

    let mut expected = [tops[0], tops[1], seconds[0], seconds[1]];
    expected.sort_unstable();
    assert!(expected.iter().all(|&id| exiled_with_grant(&runner, id)));
    assert_eq!(exiled(&runner), expected, "two each from P1 and P2");
    assert_eq!(zone(&runner, tops[2]), Zone::Library);
}

/// CR 800.4a: a damaged opponent who has left the game has no library to exile from.
#[test]
fn a_damaged_opponent_who_left_the_game_is_skipped() {
    let mut table = Table::new(3);
    let [_, p2_top] = [P1, P2].map(|player| table.top(player));
    let pirates = [table.pirate(), table.pirate()];
    table.scenario.with_life(P1, 1);
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    attack_to_trigger(
        &mut runner,
        breeches,
        &[
            (pirates[0], AttackTarget::Player(P1)),
            (pirates[1], AttackTarget::Player(P2)),
        ],
    );
    assert!(runner.state().players[1].is_eliminated);
    resolve_trigger(&mut runner);

    assert!(exiled_with_grant(&runner, p2_top));
    assert_eq!(granted(&runner), [p2_top]);
}

/// When the only damaged opponent has left the game, "those cards" is empty: the
/// permission must not fall back to the cards an earlier trigger exiled.
#[test]
fn exiling_nothing_grants_nothing() {
    let mut table = Table::new(3);
    let [_, card_a] = [P1, P2].map(|player| table.top(player));
    let pirate = table.pirate();
    table.scenario.with_life(P1, 1);
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    attack_to_trigger(&mut runner, breeches, &[(pirate, AttackTarget::Player(P2))]);
    resolve_trigger(&mut runner);
    assert!(exiled_with_grant(&runner, card_a));

    drive(&mut runner, |r| r.state().active_player == P1);
    drive(&mut runner, |r| settled_in(r, Phase::PreCombatMain, P0));
    assert_eq!(zone(&runner, card_a), Zone::Exile);
    assert!(granted(&runner).is_empty(), "the first permission ended");
    let latest = runner
        .state()
        .tracked_object_sets
        .iter()
        .max_by_key(|(id, _)| id.0)
        .map(|(_, members)| members.clone());
    assert_eq!(
        latest,
        Some(vec![card_a]),
        "reach guard: card A is what a stale lookup would find"
    );

    attack_to_trigger(&mut runner, breeches, &[(pirate, AttackTarget::Player(P1))]);
    assert!(runner.state().players[1].is_eliminated);
    resolve_trigger(&mut runner);

    assert_eq!(zone(&runner, card_a), Zone::Exile);
    assert!(granted(&runner).is_empty());
    assert_eq!(
        exiled(&runner)
            .into_iter()
            .filter(|id| runner.state().objects[id].owner != P1)
            .collect::<Vec<_>>(),
        [card_a],
        "no further card is exiled"
    );
}

// ---------------------------------------------------------------------------
// Playing the cards
// ---------------------------------------------------------------------------

/// Ruling: "You must follow the normal timing permissions and restrictions for each
/// exiled card." And "you" is Breeches's controller, not the card's owner.
#[test]
fn exiled_spells_follow_normal_timing_and_only_breeches_controller_may_cast_them() {
    let mut table = Table::new(3);
    let bolt = table.top_bolt(P1);
    let tusker = table.top_creature(P2, "Kalonian Tusker", "{G}{G}");
    let pirates = [table.pirate(), table.pirate()];
    let mountains = table.mountains(P0, 3);
    let p1_mountain = table.mountains(P1, 1);
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    attack_to_trigger(
        &mut runner,
        breeches,
        &[
            (pirates[0], AttackTarget::Player(P1)),
            (pirates[1], AttackTarget::Player(P2)),
        ],
    );
    resolve_trigger(&mut runner);
    assert!(exiled_with_grant(&runner, bolt) && exiled_with_grant(&runner, tusker));
    assert_eq!(runner.state().phase, Phase::CombatDamage);
    assert_eq!(untapped(&runner, &mountains), 3);
    assert!(can_cast_object_now(runner.state(), P0, bolt), "an instant");
    assert_cast_refused(&mut runner, P0, tusker, SORCERY_TIMING);

    to_postcombat_main(&mut runner);
    assert!(can_cast_object_now(runner.state(), P0, tusker));
    runner.cast(tusker).resolve();
    assert_eq!(zone(&runner, tusker), Zone::Battlefield);
    assert_eq!(runner.state().objects[&tusker].controller, P0);

    assert!(can_cast_object_now(runner.state(), P0, bolt));
    drive(&mut runner, |r| settled_in(r, Phase::PostCombatMain, P1));
    assert_eq!(untapped(&runner, &p1_mountain), 1);
    assert_cast_refused(&mut runner, P1, bolt, NO_PERMISSION);

    drive(&mut runner, |r| settled_in(r, Phase::End, P0));
    let life = runner.life(P2);
    runner.cast(bolt).target_player(P2).resolve();
    assert_eq!(runner.life(P2), life - 3);
    assert_eq!(zone(&runner, bolt), Zone::Graveyard);
}

/// Ruling: "If you don't play one of the exiled cards, it remains exiled. It won't
/// be available to be played on future turns."
#[test]
fn an_unplayed_card_stays_exiled_without_its_permission() {
    let mut table = Table::new(3);
    let bolt = table.top_bolt(P1);
    let pirate = table.pirate();
    let mountains = table.mountains(P0, 1);
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    plunder(&mut runner, breeches, &[(pirate, AttackTarget::Player(P1))]);
    assert!(exiled_with_grant(&runner, bolt));
    assert!(can_cast_object_now(runner.state(), P0, bolt));

    // The first future turn is an opponent's: the permission is already gone there.
    drive(&mut runner, |r| {
        r.state().active_player == P1 && has_priority(r, P0)
    });
    assert_eq!(untapped(&runner, &mountains), 1);
    assert!(granted(&runner).is_empty());
    assert_cast_refused(&mut runner, P0, bolt, NO_PERMISSION);

    drive(&mut runner, |r| settled_in(r, Phase::PreCombatMain, P0));
    assert_eq!(untapped(&runner, &mountains), 1);
    assert_eq!(zone(&runner, bolt), Zone::Exile);
    assert!(granted(&runner).is_empty());
    assert_cast_refused(&mut runner, P0, bolt, NO_PERMISSION);
}

/// "You may PLAY those cards": an exiled land is played, and only the exiled one.
#[test]
fn an_exiled_land_can_be_played() {
    let mut table = Table::new(3);
    let under = table.top_land(P1, "Island");
    let forest = table.top_land(P1, "Forest");
    let pirate = table.pirate();
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    plunder(&mut runner, breeches, &[(pirate, AttackTarget::Player(P1))]);
    assert!(exiled_with_grant(&runner, forest));

    let action = play_land_action(&runner, under);
    let error = runner
        .act(action)
        .expect_err("a library card is not playable");
    assert!(
        matches!(&error, EngineError::InvalidAction(reason)
            if reason == "Card not found in hand, graveyard, exile, or library with play permission"),
        "{error:?}"
    );
    assert_eq!(zone(&runner, under), Zone::Library);

    let action = play_land_action(&runner, forest);
    runner.act(action).expect("play the exiled land");
    assert_eq!(zone(&runner, forest), Zone::Battlefield);
    assert_eq!(runner.state().objects[&forest].controller, P0);
}

/// Ruling: "If one is a land, you can't play it unless you have land plays
/// available." (CR 305.2b)
#[test]
fn an_exiled_land_still_needs_a_land_play() {
    let mut table = Table::new(3);
    let forest = table.top_land(P1, "Forest");
    let pirate = table.pirate();
    let mountain = table
        .scenario
        .add_land_to_hand(P0, "Mountain")
        .as_basic()
        .with_subtypes(vec!["Mountain"])
        .id();
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    let action = play_land_action(&runner, mountain);
    runner.act(action).expect("play the Mountain");
    assert_eq!(zone(&runner, mountain), Zone::Battlefield);
    plunder(&mut runner, breeches, &[(pirate, AttackTarget::Player(P1))]);
    assert!(exiled_with_grant(&runner, forest));

    let action = play_land_action(&runner, forest);
    let error = runner.act(action).expect_err("the land play is used");
    assert!(
        matches!(&error, EngineError::ActionNotAllowed(reason)
            if reason == "Already played maximum lands this turn"),
        "{error:?}"
    );
    assert_eq!(zone(&runner, forest), Zone::Exile);
}

/// CR 609.4b + CR 107.4c: "mana of any color" pays colored symbols, never {C}, and
/// only for "those spells".
#[test]
fn red_mana_pays_any_color_for_the_exiled_spells_only() {
    let mut table = Table::new(3);
    let tusker = table.top_creature(P1, "Kalonian Tusker", "{G}{G}");
    let reshaper = printed(
        table
            .scenario
            .add_creature_to_library_top(P2, "Matter Reshaper", 3, 2),
        "{2}{C}",
        MATTER_RESHAPER,
    );
    let hand_tusker = printed(
        table
            .scenario
            .add_creature_to_hand(P0, "Kalonian Tusker", 3, 3),
        "{G}{G}",
        "",
    );
    let pirates = [table.pirate(), table.pirate()];
    let mountains = table.mountains(P0, 3);
    let breeches = table.breeches;
    let mut runner = table.scenario.build();

    plunder(
        &mut runner,
        breeches,
        &[
            (pirates[0], AttackTarget::Player(P1)),
            (pirates[1], AttackTarget::Player(P2)),
        ],
    );
    assert!(exiled_with_grant(&runner, tusker) && exiled_with_grant(&runner, reshaper));
    assert_eq!(untapped(&runner, &mountains), 3);
    assert_cast_refused(&mut runner, P0, reshaper, CANT_PAY_MANA);
    assert_cast_refused(&mut runner, P0, hand_tusker, CANT_PAY_MANA);
    assert_eq!(untapped(&runner, &mountains), 3);

    assert!(can_cast_object_now(runner.state(), P0, tusker));
    runner.cast(tusker).resolve();
    assert_eq!(zone(&runner, tusker), Zone::Battlefield);
    assert_eq!(
        untapped(&runner, &mountains),
        1,
        "two Mountains paid {{G}}{{G}}"
    );
}

/// Ruling: "You'll still pay all costs for a spell cast this way."
#[test]
fn an_exiled_spell_still_costs_its_mana() {
    for (count, castable) in [(1, false), (2, true)] {
        let mut table = Table::new(3);
        let tusker = table.top_creature(P1, "Kalonian Tusker", "{G}{G}");
        let pirate = table.pirate();
        let mountains = table.mountains(P0, count);
        let breeches = table.breeches;
        let mut runner = table.scenario.build();

        plunder(&mut runner, breeches, &[(pirate, AttackTarget::Player(P1))]);
        assert!(exiled_with_grant(&runner, tusker));
        assert_eq!(untapped(&runner, &mountains), count);
        if castable {
            runner.cast(tusker).resolve();
            assert_eq!(zone(&runner, tusker), Zone::Battlefield);
            assert_eq!(untapped(&runner, &mountains), 0);
        } else {
            assert_cast_refused(&mut runner, P0, tusker, CANT_PAY_MANA);
        }
    }
}

/// Ruling: "... including additional costs." With no creature to sacrifice, Bone
/// Splinters can't be cast.
#[test]
fn an_exiled_spell_still_costs_its_additional_cost() {
    for has_fodder in [false, true] {
        let mut table = Table::new(3);
        let splinters = printed(
            table
                .scenario
                .add_spell_to_library_top(P1, "Bone Splinters", false),
            "{B}",
            BONE_SPLINTERS,
        );
        let victim = table.scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
        let pirate = table.pirate();
        let fodder = has_fodder.then(|| table.scenario.add_vanilla(P0, 1, 1));
        let mountains = table.mountains(P0, 1);
        let breeches = table.breeches;
        let mut runner = table.scenario.build();

        plunder(&mut runner, breeches, &[(pirate, AttackTarget::Player(P1))]);
        assert!(exiled_with_grant(&runner, splinters));
        for id in [breeches, pirate] {
            move_to_zone(runner.state_mut(), id, Zone::Graveyard, &mut Vec::new());
        }
        assert_eq!(untapped(&runner, &mountains), 1);
        assert_eq!(zone(&runner, victim), Zone::Battlefield, "a legal target");

        match fodder {
            None => {
                assert_cast_refused(&mut runner, P0, splinters, CANT_PAY_ADDITIONAL);
                assert_eq!(zone(&runner, victim), Zone::Battlefield);
            }
            Some(fodder) => {
                assert!(can_cast_object_now(runner.state(), P0, splinters));
                runner
                    .cast(splinters)
                    .target_object(victim)
                    .sacrifice_with(&[fodder])
                    .resolve();
                assert_eq!(zone(&runner, fodder), Zone::Graveyard, "the cost");
                assert_eq!(zone(&runner, victim), Zone::Graveyard, "the effect");
                assert_eq!(untapped(&runner, &mountains), 0);
            }
        }
    }
}

/// Ruling: "You may also pay alternative costs if any are available."
#[test]
fn an_exiled_spell_can_be_cast_for_its_alternative_cost() {
    // Six Mountains can pay either cost: declining the alternative is a choice too.
    for (count, castable, alternative) in [(1, false, false), (2, true, true), (6, true, false)] {
        let mut table = Table::new(3);
        let fireblast = printed(
            table
                .scenario
                .add_spell_to_library_top(P1, "Fireblast", true),
            "{4}{R}{R}",
            FIREBLAST,
        );
        let pirate = table.pirate();
        let mountains = table.mountains(P0, count);
        let breeches = table.breeches;
        let mut runner = table.scenario.build();

        plunder(&mut runner, breeches, &[(pirate, AttackTarget::Player(P1))]);
        assert!(exiled_with_grant(&runner, fireblast));
        assert_eq!(untapped(&runner, &mountains), count);
        assert_eq!(can_cast_object_now(runner.state(), P0, fireblast), castable);
        if !castable {
            continue;
        }
        let cast = runner.cast(fireblast).target_player(P2);
        if alternative {
            cast.accept_optional().sacrifice_with(&mountains).resolve();
        } else {
            cast.decline_optional().resolve();
        }
        assert_eq!(zone(&runner, fireblast), Zone::Graveyard);
        assert_eq!(runner.life(P2), 16);
        // The alternative sacrifices the Mountains; the mana cost taps all six.
        let spent_to = if alternative {
            Zone::Graveyard
        } else {
            Zone::Battlefield
        };
        for &mountain in &mountains {
            assert_eq!(zone(&runner, mountain), spent_to);
        }
        assert_eq!(untapped(&runner, &mountains), 0);
    }
}

fn activate(runner: &mut GameRunner, source: ObjectId) {
    runner
        .act(GameAction::ActivateAbility {
            source_id: source,
            ability_index: 0,
            payment_mode: CastPaymentMode::Auto,
        })
        .expect("legal activation");
}
