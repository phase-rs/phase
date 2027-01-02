//! "Each attacking creature [and each blocking creature] doesn't untap during its controller's
//! next untap step."
//!
//! Tangle: "The creatures that are not going to untap are determined at the time this spell
//! resolves." (2025-09-19) Spore Cloud: "If an affected creature changes controllers before its
//! old controller's next untap step, Spore Cloud will prevent it from being untapped during its
//! new controller's next untap step." and "If a creature affected by Spore Cloud is untapped at
//! the time its controller's next untap step begins, the 'doesn't untap' effect doesn't do
//! anything. It won't apply at some later time when that creature is tapped." (2008-10-01)
//!
//! CR 502.3: effects can keep permanents from untapping. CR 109.4 + CR 611.2a: the step that ends
//! the effect is named through each affected creature. `exhaustion_next_untap_step.rs` holds the
//! opposite case, a restriction on one player's permanents that later permanents join.

use engine::game::combat::AttackTarget;
use engine::game::object_reads::Reader;
use engine::game::scenario::{GameRunner, GameScenario, P0, P1};
use engine::types::actions::GameAction;
use engine::types::game_state::WaitingFor;
use engine::types::identifiers::ObjectId;
use engine::types::mana::{parse_mtgjson_mana_cost, ManaType, ManaUnit};
use engine::types::phase::Phase;
use engine::types::player::PlayerId;

const TANGLE: &str = "Prevent all combat damage that would be dealt this turn.\n\
     Each attacking creature doesn't untap during its controller's next untap step.";
const SPORE_CLOUD: &str = "Tap all blocking creatures. Prevent all combat damage that would be dealt this turn. \
     Each attacking creature and each blocking creature doesn't untap during its controller's next untap step.";

struct Game {
    runner: GameRunner,
    /// P0's, attacking P1.
    attacker: ObjectId,
    /// P0's, starts tapped and out of combat.
    idle: ObjectId,
    /// P1's.
    blocker: ObjectId,
    /// P1's, starts tapped and out of combat.
    bystander: ObjectId,
    spell: ObjectId,
    magic: ObjectId,
}

/// P0's turn. P1 holds the Fog and Control Magic with the mana for both.
fn game(name: &str, cost: &str, oracle: &str) -> Game {
    let mut scenario = GameScenario::new();
    scenario.at_phase(Phase::PreCombatMain);
    for player in [P0, P1] {
        for _ in 0..8 {
            scenario.add_card_to_library_top(player, "Forest");
        }
    }
    let attacker = scenario.add_creature(P0, "Grizzly Bears", 2, 2).id();
    let idle = scenario.add_creature(P0, "Runeclaw Bear", 2, 2).id();
    let blocker = scenario.add_creature(P1, "Grizzly Bears", 2, 2).id();
    let bystander = scenario.add_creature(P1, "Runeclaw Bear", 2, 2).id();
    let spell = scenario
        .add_spell_to_hand_from_oracle(P1, name, true, oracle)
        .with_mana_cost(parse_mtgjson_mana_cost(cost))
        .id();
    let magic = scenario
        .add_enchantment_to_hand_from_oracle(P1, "Control Magic", "")
        .with_subtypes(vec!["Aura"])
        .from_oracle_text_with_keywords(
            &["Enchant"],
            "Enchant creature\nYou control enchanted creature.",
        )
        .with_mana_cost(parse_mtgjson_mana_cost("{2}{U}{U}"))
        .id();
    let mut runner = scenario.build();
    for id in [idle, bystander] {
        runner.state_mut().objects.get_mut(&id).unwrap().tapped = true;
    }
    Game {
        runner,
        attacker,
        idle,
        blocker,
        bystander,
        spell,
        magic,
    }
}

impl Game {
    /// Takes the default answer to every prompt (no attacks, no blocks) until `done` holds.
    fn play_until(&mut self, label: &str, done: impl Fn(&GameRunner) -> bool) {
        for _ in 0..400 {
            if done(&self.runner) {
                return;
            }
            match self.runner.state().waiting_for {
                WaitingFor::Priority { .. } => {
                    self.runner.act(GameAction::PassPriority).unwrap();
                }
                WaitingFor::DeclareAttackers { .. } => {
                    self.runner.declare_attackers(&[]).unwrap();
                }
                WaitingFor::DeclareBlockers { .. } => {
                    self.runner.declare_blockers(&[]).unwrap();
                }
                ref other => panic!("{label}: unexpected prompt {other:?}"),
            }
        }
        panic!("{label}: never reached");
    }

    fn attack(&mut self) {
        self.attack_with(&[self.attacker]);
    }

    fn attack_with(&mut self, attackers: &[ObjectId]) {
        self.play_until("declare attackers", |r| {
            matches!(r.state().waiting_for, WaitingFor::DeclareAttackers { .. })
        });
        let attacks: Vec<_> = attackers
            .iter()
            .map(|&id| (id, AttackTarget::Player(P1)))
            .collect();
        self.runner.declare_attackers(&attacks).unwrap();
        assert!(attackers.iter().all(|&id| self.tapped(id)));
    }

    fn block(&mut self) {
        self.play_until("declare blockers", |r| {
            matches!(r.state().waiting_for, WaitingFor::DeclareBlockers { .. })
        });
        self.runner
            .declare_blockers(&[(self.blocker, self.attacker)])
            .unwrap();
    }

    /// P1 casts the Fog when they next have priority.
    fn cast_fog(&mut self) {
        let phase = self.runner.state().phase;
        self.p1_priority();
        assert_eq!(self.runner.state().phase, phase, "still in the same step");
        self.runner.cast(self.spell).resolve();
    }

    fn p1_priority(&mut self) {
        self.play_until("P1's priority", |r| {
            matches!(r.state().waiting_for, WaitingFor::Priority { player: P1 })
        });
        let green = ManaUnit::new(ManaType::Green, ObjectId(0), false, vec![]);
        let blue = ManaUnit::new(ManaType::Blue, ObjectId(0), false, vec![]);
        let pool = &mut self.runner.state_mut().players[1].mana_pool;
        for unit in [vec![green; 3], vec![blue; 4]].concat() {
            pool.add(unit);
        }
    }

    /// To the upkeep after `player`'s next untap step, in which no one has priority (CR 502.4).
    fn advance_to_next_upkeep_of(&mut self, player: PlayerId) {
        let start = self.runner.state().turn_number;
        self.play_until("upkeep", |r| {
            let state = r.state();
            state.turn_number > start
                && state.active_player == player
                && state.phase == Phase::Upkeep
        });
    }

    fn tapped(&self, id: ObjectId) -> bool {
        self.runner.state().objects[&id].tapped
    }

    fn damage(&self, id: ObjectId) -> u32 {
        self.runner.state().objects[&id].damage_marked(Reader::Outside)
    }
}

#[test]
fn tangle_holds_the_attackers_through_their_controllers_next_untap_step() {
    let mut game = game("Tangle", "{1}{G}", TANGLE);
    let life = game.runner.life(P1);
    game.attack();
    game.cast_fog();

    // The caster's own untap step comes first and doesn't end the effect.
    game.advance_to_next_upkeep_of(P1);
    assert_eq!(game.runner.life(P1), life, "combat damage was prevented");
    assert!(!game.tapped(game.bystander));

    game.advance_to_next_upkeep_of(P0);
    assert!(game.tapped(game.attacker));
    assert!(!game.tapped(game.idle), "it wasn't attacking");

    game.advance_to_next_upkeep_of(P0);
    assert!(!game.tapped(game.attacker));
}

#[test]
fn spore_cloud_holds_attackers_and_blockers_through_their_own_untap_steps() {
    let mut game = game("Spore Cloud", "{1}{G}{G}", SPORE_CLOUD);
    game.attack();
    game.block();
    game.cast_fog();
    assert!(game.tapped(game.blocker), "it taps the blocking creatures");
    game.play_until("end of combat", |r| {
        r.state().phase == Phase::PostCombatMain
    });
    assert_eq!(
        (game.damage(game.attacker), game.damage(game.blocker)),
        (0, 0),
        "combat damage was prevented"
    );

    game.advance_to_next_upkeep_of(P1);
    assert!(game.tapped(game.blocker));
    assert!(!game.tapped(game.bystander), "it wasn't blocking");
    assert!(game.tapped(game.attacker));

    game.advance_to_next_upkeep_of(P0);
    assert!(game.tapped(game.attacker));
    assert!(!game.tapped(game.idle), "it wasn't attacking");

    game.advance_to_next_upkeep_of(P1);
    assert!(!game.tapped(game.blocker));
    game.advance_to_next_upkeep_of(P0);
    assert!(!game.tapped(game.attacker));
}

/// "If used after attackers are declared but before blockers are declared, it does the Fog effect
/// and makes attackers not untap as normal." (2004-10-04)
#[test]
fn spore_cloud_before_blocks_leaves_a_later_blocker_alone() {
    let mut game = game("Spore Cloud", "{1}{G}{G}", SPORE_CLOUD);
    game.attack();
    game.cast_fog();
    game.block();
    let blocker = game.blocker;
    game.runner
        .state_mut()
        .objects
        .get_mut(&blocker)
        .unwrap()
        .tapped = true;

    game.advance_to_next_upkeep_of(P1);
    assert!(!game.tapped(game.blocker));
    game.advance_to_next_upkeep_of(P0);
    assert!(game.tapped(game.attacker));
}

#[test]
fn spore_cloud_follows_a_creature_to_its_new_controller() {
    let mut game = game("Spore Cloud", "{1}{G}{G}", SPORE_CLOUD);
    game.attack();
    game.cast_fog();

    // P1's next turn: the attacker is still P0's as P1 untaps, then P1 takes it.
    game.advance_to_next_upkeep_of(P1);
    game.play_until("P1's main phase", |r| {
        r.state().phase == Phase::PreCombatMain
    });
    game.p1_priority();
    game.runner
        .cast(game.magic)
        .target_object(game.attacker)
        .resolve();
    assert_eq!(game.runner.state().objects[&game.attacker].controller, P1);

    // P0's untap step is no longer its controller's, so the effect waits for P1's.
    game.advance_to_next_upkeep_of(P0);
    game.advance_to_next_upkeep_of(P1);
    assert!(game.tapped(game.attacker));
    game.advance_to_next_upkeep_of(P1);
    assert!(!game.tapped(game.attacker));
}

#[test]
fn spore_cloud_is_used_up_by_a_step_that_finds_the_creature_untapped() {
    for untap_first_attacker in [true, false] {
        let mut game = game("Spore Cloud", "{1}{G}{G}", SPORE_CLOUD);
        let (already_untapped, still_tapped) = if untap_first_attacker {
            (game.attacker, game.idle)
        } else {
            (game.idle, game.attacker)
        };
        let set_tapped = |game: &mut Game, id, tapped| {
            game.runner.state_mut().objects.get_mut(&id).unwrap().tapped = tapped;
        };

        let idle = game.idle;
        set_tapped(&mut game, idle, false);
        game.attack_with(&[game.attacker, game.idle]);
        game.cast_fog();
        game.advance_to_next_upkeep_of(P1);
        set_tapped(&mut game, already_untapped, false);
        game.advance_to_next_upkeep_of(P0);
        assert!(game.tapped(still_tapped), "the effect held this attacker");
        set_tapped(&mut game, already_untapped, true);
        game.advance_to_next_upkeep_of(P0);
        assert!(!game.tapped(already_untapped));
    }
}
