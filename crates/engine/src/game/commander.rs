use std::collections::HashMap;

use crate::types::card::CardFace;
use crate::types::game_state::GameState;
use crate::types::identifiers::ObjectId;
use crate::types::mana::{ManaColor, ManaCost};
use crate::types::player::PlayerId;
use crate::types::zones::Zone;

/// CR 903.8: Commander tax — {2} additional cost per previous cast from command zone.
pub fn commander_tax(state: &GameState, commander_id: ObjectId) -> u32 {
    state
        .commander_cast_count
        .get(&commander_id)
        .copied()
        .unwrap_or(0)
        * 2
}

/// CR 408.3 + CR 903.8: Record that a commander was cast from the command zone, incrementing its cast count.
pub fn record_commander_cast(state: &mut GameState, commander_id: ObjectId) {
    *state.commander_cast_count.entry(commander_id).or_insert(0) += 1;
    if let Some(obj) = state.objects.get(&commander_id) {
        if obj.uses_command_zone_rules() {
            state.commander_cast_owners.insert(commander_id, obj.owner);
        }
    }
}

/// CR 903.8: Count previous times `player` has cast their commander(s) from
/// the command zone this game.
pub fn commander_casts_from_command_zone(state: &GameState, player: PlayerId) -> u32 {
    state
        .commander_cast_count
        .iter()
        .filter(|(commander_id, _)| {
            cast_owner_for_command_zone_count(state, **commander_id) == Some(player)
        })
        .map(|(_, count)| *count)
        .sum()
}

/// CR 903.8: Resolve which player owns a recorded command-zone cast for aggregation.
fn cast_owner_for_command_zone_count(
    state: &GameState,
    commander_id: ObjectId,
) -> Option<PlayerId> {
    if let Some(&owner) = state.commander_cast_owners.get(&commander_id) {
        return Some(owner);
    }
    // Legacy saves / tests that called `record_commander_cast` before owner stamping.
    state
        .objects
        .get(&commander_id)
        .filter(|obj| obj.uses_command_zone_rules())
        .map(|obj| obj.owner)
}

/// CR 903.3d: "you control a commander" (generic) — true when any commander on
/// the battlefield is controlled by `player`, regardless of owner. A stolen
/// opponent's commander DOES satisfy this condition.
pub fn controls_any_commander(state: &GameState, player: PlayerId) -> bool {
    state.battlefield.iter().any(|id| {
        state
            .objects
            .get(id)
            // CR 702.26b: a phased-out permanent is treated as though it does not exist.
            .is_some_and(|obj| {
                obj.is_commander_object() && obj.controller == player && obj.is_phased_in()
            })
    })
}

/// CR 903.3 + CR 109.5: "you control your commander" (Lieutenant) — true when a
/// commander on the battlefield is both owned AND controlled by `player`. A
/// commander the player has gained control of from an opponent is that
/// opponent's commander, not the player's, so it does NOT satisfy this condition.
pub fn controls_own_commander(state: &GameState, player: PlayerId) -> bool {
    state.battlefield.iter().any(|id| {
        state
            .objects
            .get(id)
            // CR 702.26b: a phased-out permanent is treated as though it does not exist.
            .is_some_and(|obj| {
                obj.is_commander_object()
                    && obj.owner == player
                    && obj.controller == player
                    && obj.is_phased_in()
            })
    })
}

/// CR 903.10a: A player who has been dealt 21 or more combat damage by the same commander
/// over the course of the game loses the game.
///
/// Returns the remaining headroom in commander damage from `commander_id` to `defender`
/// before that loss condition fires — i.e., the smallest amount of additional combat damage
/// from this commander that would be lethal under the rule.
///
/// Returns `None` when the active format has no commander-damage threshold configured
/// (e.g., FFA / Standard) or when `commander_id` does not refer to a commander object.
/// Saturates to `0` when the threshold has already been reached (i.e., the player has
/// already lost to this commander but state-based actions have not yet fired).
pub fn commander_lethal_headroom(
    state: &GameState,
    defender: PlayerId,
    commander_id: ObjectId,
) -> Option<u32> {
    let threshold = state.format_config.commander_damage_threshold?;
    let obj = state.objects.get(&commander_id)?;
    if !obj.is_commander {
        return None;
    }
    let existing: u32 = state
        .commander_damage
        .iter()
        .filter(|e| e.player == defender && e.commander == commander_id)
        .map(|e| e.damage)
        .sum();
    Some(u32::from(threshold).saturating_sub(existing))
}

/// CR 903.9a: Find commanders in graveyard or exile that were put there since
/// the last SBA check. Their owner may put them into the command zone. Returns
/// the first eligible `(ObjectId, PlayerId, Zone)` tuple, or `None`.
///
/// CR 903.9b hand/library returns are a replacement effect at the would-move
/// boundary; see `replacement::commander_hand_or_library_return_applies`.
///
/// CR 903.9c (merged/melded commander): when a commander component is put into
/// a graveyard or exile as its merged permanent leaves, it retains
/// `is_commander` and is eligible for this CR 903.9a check like a standalone
/// commander. Hand/library components are not eligible for this SBA helper.
pub fn commander_eligible_for_zone_return(state: &GameState) -> Option<(ObjectId, PlayerId, Zone)> {
    state.objects.values().find_map(|obj| {
        // CR 903.3 + CR 111.6: command-zone roles designate cards, not tokens.
        // This defensive gate also lets CR 704.5d remove malformed legacy
        // token copies instead of pausing SBA processing for an impossible choice.
        if obj.is_token {
            return None;
        }
        // Oathbreaker RC: signature spells return to the command zone just like
        // commanders.
        if !obj.uses_command_zone_rules() {
            return None;
        }
        // CR 903.9a: only graveyard and exile are state-based returns.
        if !matches!(obj.zone, Zone::Graveyard | Zone::Exile) {
            return None;
        }
        // Skip if the owner already declined this SBA cycle.
        if state.commander_declined_zone_return.contains(&obj.id) {
            return None;
        }
        // CR 903.9a + CR 800.4a: the return is the OWNER's choice, and a player who has left
        // the game is no longer one of CR 102.1's people in the game — their owned objects
        // left with them and they no longer receive priority to answer. Offering it would park
        // the SBA loop on a choice nobody can make.
        if !crate::game::players::is_alive(state, obj.owner) {
            return None;
        }
        Some((obj.id, obj.owner, obj.zone))
    })
}

/// CR 903.4 + CR 903.4a + CR 903.4f + CR 702.124c: The combined color identity of
/// `player`'s commander(s), or `None` when the player has no commander.
///
/// `None` (CR 903.4f: the quality is undefined) is distinct from `Some(vec![])`
/// (a colorless commander: a defined identity containing no colors). Partner
/// commanders combine (CR 702.124c).
///
/// Source of truth, in order:
/// 1. The registered deck pool's `current_commander` faces and its latched
///    `commander_chosen_colors`, read by [`registered_commander_color_identity`]
///    (CR 903.4a: identity is established for the card as the game began, and
///    includes back faces per CR 903.4d; CR 903.4b: it includes a color a
///    commander chose before the game began). A registered colorless commander
///    is authoritative: its empty union is returned as `Some(vec![])` rather
///    than falling through.
/// 2. When no pool with a non-empty `current_commander` is registered for `player`
///    (scenarios, tests, and every seat of a game without commanders), the printed
///    `base_color` and `base_mana_cost` of `is_commander` objects owned by `player`.
///
/// Limitation of the fallback: it approximates identity from the current face's
/// printed color and mana cost. It does not read mana symbols in rules text
/// (CR 903.4 "mana cost or rules text"), nor the other face of a transformed
/// double-faced commander (CR 903.4d), and a face-down commander reads as
/// colorless. Real commander games take path 1.
pub fn defined_commander_color_identity(
    state: &GameState,
    player: PlayerId,
) -> Option<Vec<ManaColor>> {
    if let Some(identity) = registered_commander_color_identity(state, player) {
        return Some(identity);
    }

    let mut identity: Vec<ManaColor> = Vec::new();
    let mut has_commander = false;
    for obj in state
        .objects
        .values()
        .filter(|obj| obj.is_commander && obj.owner == player)
    {
        has_commander = true;
        // CR 903.4a: identity is established before the game and is not changed by
        // color-changing effects (CR 613.1e, layer 5) or copy effects (CR 613.1a,
        // layer 1) applied to the commander object, so read the printed
        // characteristics, never the layer-modified `color` / `mana_cost`.
        for &c in &obj.base_color {
            push_identity_color(&mut identity, c);
        }
        for c in super::printed_cards::derive_colors_from_mana_cost(&obj.base_mana_cost) {
            push_identity_color(&mut identity, c);
        }
    }
    has_commander.then_some(identity)
}

/// CR 903.4 + CR 903.4a + CR 702.124c: The combined color identity of the
/// commander(s) registered for `player` in this game, or `None` when no pool
/// with a non-empty `current_commander` is registered for `player`.
///
/// It reads the pool's `current_commander` (this game's commanders), not its
/// `registered_commander`, plus the colors those commanders chose before the
/// game began (CR 903.4b), which `load_decks` latched in the pool's
/// `commander_chosen_colors`.
///
/// This is source 1 of [`defined_commander_color_identity`], which tries it
/// first. It reads only the registered card faces and the latch, never a game
/// object, so a commander's current zone, face, or a viewer projection's
/// redaction of it cannot change the answer.
pub fn registered_commander_color_identity(
    state: &GameState,
    player: PlayerId,
) -> Option<Vec<ManaColor>> {
    let pool = state
        .deck_pools
        .iter()
        .find(|pool| pool.player == player && !pool.current_commander.is_empty())?;
    let mut identity: Vec<ManaColor> = Vec::new();
    for entry in pool.current_commander.iter() {
        for color in card_face_color_identity(&entry.card) {
            push_identity_color(&mut identity, color);
        }
    }
    // CR 903.4b: a color a commander chose before the game began is part of its color
    // identity throughout the game, even as it changes zones; latched when the decks loaded
    // (CR 903.4a).
    for &color in &pool.commander_chosen_colors {
        push_identity_color(&mut identity, color);
    }
    Some(identity)
}

/// CR 903.4: Compute the combined color identity of `player`'s commander(s).
///
/// Returns an empty vector both if the player has no commander and if their
/// commander is colorless; callers that must tell these apart use
/// [`defined_commander_color_identity`]. Callers must interpret the no-commander
/// case per CR 903.4f: "If an ability refers to the colors or number of colors
/// in a commander's color identity, that quality is undefined if that player
/// doesn't have a commander."
pub fn commander_color_identity(state: &GameState, player: PlayerId) -> Vec<ManaColor> {
    defined_commander_color_identity(state, player).unwrap_or_default()
}

fn card_face_color_identity(face: &CardFace) -> Vec<ManaColor> {
    if !face.color_identity.is_empty() {
        return ManaColor::ALL
            .iter()
            .copied()
            .filter(|color| face.color_identity.contains(color))
            .collect();
    }

    let mut identity = Vec::new();
    if let Some(overrides) = &face.color_override {
        for &color in overrides {
            push_identity_color(&mut identity, color);
        }
    }
    for color in super::printed_cards::derive_colors_from_mana_cost(&face.mana_cost) {
        push_identity_color(&mut identity, color);
    }
    identity
}

fn push_identity_color(identity: &mut Vec<ManaColor>, color: ManaColor) {
    if !identity.contains(&color) {
        identity.push(color);
    }
}

/// CR 205.3m + CR 903.3: The set of creature subtypes ("creature types") across
/// `player`'s commander(s).
///
/// CR 205.3m: creature types are the subtypes shared by creatures and kindreds,
/// so only commanders that are creatures contribute. Reads
/// `deck_pools.current_commander` first (pre-game registration), falling back to
/// live `is_commander && owner == player` objects when the pool yields no
/// creature types (unlike [`defined_commander_color_identity`], where a registered
/// commander's identity is authoritative even when it is colorless). Partner
/// commanders merge their type sets.
/// Subtypes are deduplicated case-insensitively, preserving first-seen casing.
///
/// Returns an empty vector when the player has no commander (CR 903.3: a card
/// must be designated a commander for this reference to resolve). Callers that
/// gate a spend on "shares a creature type with your commander" treat an empty
/// set as "no type shared" — the spend simply doesn't qualify.
//
// TODO(strict): CR 702.73a — a Changeling commander is every creature type and
// should match any creature subtype. Reads the registered printed subtypes, or the
// commander object's current (layer-modified) subtypes in the object fallback (no
// pool, or a pool whose commanders yield no creature types); no CDA expansion,
// until that is generalized.
pub fn commander_creature_types(state: &GameState, player: PlayerId) -> Vec<String> {
    let mut types: Vec<String> = Vec::new();

    if let Some(pool) = state.deck_pools.iter().find(|pool| pool.player == player) {
        for entry in pool.current_commander.iter() {
            if entry
                .card
                .card_type
                .core_types
                .contains(&crate::types::card_type::CoreType::Creature)
            {
                for subtype in &entry.card.card_type.subtypes {
                    push_creature_type(&mut types, subtype);
                }
            }
        }
        if !types.is_empty() {
            return types;
        }
    }

    for obj in state
        .objects
        .values()
        .filter(|obj| obj.is_commander && obj.owner == player)
    {
        if obj
            .card_types
            .core_types
            .contains(&crate::types::card_type::CoreType::Creature)
        {
            for subtype in &obj.card_types.subtypes {
                push_creature_type(&mut types, subtype);
            }
        }
    }
    types
}

fn push_creature_type(types: &mut Vec<String>, subtype: &str) {
    if !types
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(subtype))
    {
        types.push(subtype.to_string());
    }
}

/// CR 903.5a: Commander deck must have exactly 100 cards. CR 903.5b: Singleton except basic lands.
/// CR 408.3: In Commander, the commander card starts the game in the command zone.
///
/// Validate a Commander deck: 100 cards, singleton (except basics), all cards within
/// commander's color identity.
///
/// CR 903.4: A card's color identity includes colors from both its mana cost and
/// color indicator. Both `card_color_map` (color indicators/overrides) and
/// `card_mana_cost_map` (mana cost colors) are checked.
pub fn validate_commander_deck(
    deck_colors: &[ManaColor],
    card_names: &[String],
    card_color_map: &HashMap<String, Vec<ManaColor>>,
    card_mana_cost_map: &HashMap<String, ManaCost>,
    expected_size: u16,
) -> Result<(), Vec<String>> {
    let mut errors = Vec::new();

    // Check deck size
    if card_names.len() != expected_size as usize {
        errors.push(format!(
            "Commander deck must have exactly {} cards, found {}",
            expected_size,
            card_names.len()
        ));
    }

    // Check singleton rule (basic lands are exempt)
    let basic_lands = ["Plains", "Island", "Swamp", "Mountain", "Forest"];
    let mut counts: HashMap<&str, u32> = HashMap::new();
    for name in card_names {
        *counts.entry(name.as_str()).or_insert(0) += 1;
    }
    for (name, count) in &counts {
        if *count > 1 && !basic_lands.contains(name) {
            errors.push(format!(
                "Commander deck is singleton: '{}' appears {} times",
                name, count
            ));
        }
    }

    // CR 903.4: Check color identity from color indicators/overrides.
    for (name, colors) in card_color_map {
        for color in colors {
            if !deck_colors.contains(color) {
                errors.push(format!(
                    "'{}' has color {:?} outside commander's color identity",
                    name, color
                ));
                break;
            }
        }
    }

    // CR 903.4: Check color identity from mana cost shards.
    for (name, mana_cost) in card_mana_cost_map {
        if let ManaCost::Cost { shards, .. } = mana_cost {
            for shard in shards {
                let mut violation_found = false;
                for color in ManaColor::ALL {
                    if shard.contributes_to(color) && !deck_colors.contains(&color) {
                        errors.push(format!(
                            "'{}' has color {:?} in mana cost outside commander's color identity",
                            name, color
                        ));
                        violation_found = true;
                        break;
                    }
                }
                if violation_found {
                    break;
                }
            }
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::game::deck_loading::DeckEntry;
    use crate::game::zones::create_object;
    use crate::types::card::CardFace;
    use crate::types::card_type::CoreType;
    use crate::types::format::FormatConfig;
    use crate::types::game_state::{CommanderDamageEntry, PlayerDeckPool};
    use crate::types::identifiers::CardId;
    use crate::types::mana::{ManaCost, ManaCostShard};

    fn setup_commander_game() -> GameState {
        GameState::new(FormatConfig::commander(), 4, 42)
    }

    fn create_commander_in_command_zone(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        colors: Vec<ManaColor>,
    ) -> ObjectId {
        let obj_id = create_object(
            state,
            CardId(state.next_object_id),
            owner,
            name.to_string(),
            Zone::Command,
        );
        let obj = state.objects.get_mut(&obj_id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.is_commander = true;
        obj.color = colors.clone();
        obj.base_color = colors;
        obj_id
    }

    // --- Commander Tax Tests ---

    #[test]
    fn commander_tax_zero_on_first_cast() {
        let state = setup_commander_game();
        let commander_id = ObjectId(99);
        assert_eq!(commander_tax(&state, commander_id), 0);
    }

    #[test]
    fn commander_tax_increments_correctly() {
        let mut state = setup_commander_game();
        let commander_id = ObjectId(99);

        record_commander_cast(&mut state, commander_id);
        assert_eq!(commander_tax(&state, commander_id), 2);

        record_commander_cast(&mut state, commander_id);
        assert_eq!(commander_tax(&state, commander_id), 4);

        record_commander_cast(&mut state, commander_id);
        assert_eq!(commander_tax(&state, commander_id), 6);
    }

    #[test]
    fn commander_tax_tracks_per_commander_for_partners() {
        let mut state = setup_commander_game();
        let commander_a = ObjectId(10);
        let commander_b = ObjectId(20);

        record_commander_cast(&mut state, commander_a);
        record_commander_cast(&mut state, commander_a);
        record_commander_cast(&mut state, commander_b);

        assert_eq!(commander_tax(&state, commander_a), 4);
        assert_eq!(commander_tax(&state, commander_b), 2);
    }

    #[test]
    fn commander_cast_count_sums_owned_commanders_only() {
        let mut state = setup_commander_game();
        let commander_a =
            create_commander_in_command_zone(&mut state, PlayerId(0), "Partner A", vec![]);
        let commander_b =
            create_commander_in_command_zone(&mut state, PlayerId(0), "Partner B", vec![]);
        let opponent_commander =
            create_commander_in_command_zone(&mut state, PlayerId(1), "Opponent", vec![]);
        let noncommander = create_object(
            &mut state,
            CardId(50),
            PlayerId(0),
            "Not Commander".to_string(),
            Zone::Battlefield,
        );

        record_commander_cast(&mut state, commander_a);
        record_commander_cast(&mut state, commander_a);
        record_commander_cast(&mut state, commander_b);
        record_commander_cast(&mut state, opponent_commander);
        record_commander_cast(&mut state, noncommander);

        assert_eq!(commander_casts_from_command_zone(&state, PlayerId(0)), 3);
        assert_eq!(commander_casts_from_command_zone(&state, PlayerId(1)), 1);
    }

    #[test]
    fn command_zone_cast_count_includes_signature_spells() {
        let mut state = setup_commander_game();
        let sig_id = create_object(
            &mut state,
            CardId(50),
            PlayerId(0),
            "Signature Spell".to_string(),
            Zone::Command,
        );
        state
            .objects
            .get_mut(&sig_id)
            .expect("signature object exists")
            .mark_signature_spell();

        record_commander_cast(&mut state, sig_id);

        assert_eq!(commander_tax(&state, sig_id), 2);
        assert_eq!(commander_casts_from_command_zone(&state, PlayerId(0)), 1);
    }

    // --- Zone Return Eligibility Tests (CR 903.9a) ---

    #[test]
    fn eligible_when_commander_in_graveyard() {
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(0), "Kaalia", vec![]);
        // Simulate the commander dying — move to graveyard.
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Battlefield, &mut events);
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Graveyard, &mut events);

        let result = commander_eligible_for_zone_return(&state);
        assert!(result.is_some());
        let (id, owner, zone) = result.unwrap();
        assert_eq!(id, cmd_id);
        assert_eq!(owner, PlayerId(0));
        assert_eq!(zone, Zone::Graveyard);
    }

    #[test]
    fn eligible_when_commander_in_exile() {
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(0), "Kaalia", vec![]);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Battlefield, &mut events);
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Exile, &mut events);

        let result = commander_eligible_for_zone_return(&state);
        assert!(result.is_some());
        assert_eq!(result.unwrap().2, Zone::Exile);
    }

    #[test]
    fn not_sba_eligible_when_commander_in_hand() {
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(0), "Kaalia", vec![]);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Battlefield, &mut events);
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Hand, &mut events);

        assert!(commander_eligible_for_zone_return(&state).is_none());
    }

    #[test]
    fn not_eligible_on_battlefield() {
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(0), "Kaalia", vec![]);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Battlefield, &mut events);

        assert!(commander_eligible_for_zone_return(&state).is_none());
    }

    #[test]
    fn not_eligible_in_command_zone() {
        let mut state = setup_commander_game();
        create_commander_in_command_zone(&mut state, PlayerId(0), "Kaalia", vec![]);

        assert!(commander_eligible_for_zone_return(&state).is_none());
    }

    #[test]
    fn not_eligible_for_non_commander() {
        let mut state = setup_commander_game();
        let obj_id = create_object(
            &mut state,
            CardId(50),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Graveyard,
        );
        // is_commander defaults to false

        assert!(commander_eligible_for_zone_return(&state).is_none());
        let _ = obj_id; // suppress unused warning
    }

    /// CR 903.9a + CR 800.4a: the command-zone return is a choice, and a player who has left
    /// the game makes none. The pair differs in owner liveness alone, so the refusal is
    /// attributable to that and not to a board that produces no choice at all.
    #[test]
    fn zone_return_eligibility_ends_at_the_games_edge() {
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(1), "Kaalia", vec![]);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Exile, &mut events);

        assert_eq!(
            commander_eligible_for_zone_return(&state),
            Some((cmd_id, PlayerId(1), Zone::Exile)),
            "control: with its owner in the game the exiled commander is eligible"
        );

        state
            .players
            .iter_mut()
            .find(|p| p.id == PlayerId(1))
            .expect("seat exists")
            .is_eliminated = true;
        assert_eq!(
            commander_eligible_for_zone_return(&state),
            None,
            "CR 102.1: the owner is no longer one of the people in the game"
        );
    }

    /// CR 903.9a: the liveness conjunct is added BESIDE the already-declined filter, so a
    /// living owner who declined this cycle is still refused.
    #[test]
    fn a_living_owner_who_declined_is_still_refused() {
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(1), "Kaalia", vec![]);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Exile, &mut events);
        assert!(
            commander_eligible_for_zone_return(&state).is_some(),
            "control: the same board before the decline is eligible"
        );

        state.commander_declined_zone_return.insert(cmd_id);
        assert!(
            crate::game::players::is_alive(&state, PlayerId(1)),
            "reach-guard: the owner must be ALIVE, else the liveness conjunct answers first \
             and this row stops testing the declined filter"
        );
        assert_eq!(commander_eligible_for_zone_return(&state), None);
    }

    /// CR 903.9a + CR 800.4a at the SBA pause the predicate feeds: a seat eliminated while its
    /// commander sits in exile is not asked to choose. Both halves run through
    /// `check_state_based_actions`, the production entry, on the same board shape and the same
    /// commander.
    #[test]
    fn a_departed_seat_is_not_parked_on_a_commander_zone_choice() {
        use crate::game::sba::check_state_based_actions;
        use crate::types::game_state::WaitingFor;

        let build = || {
            let mut state = setup_commander_game();
            let cmd_id =
                create_commander_in_command_zone(&mut state, PlayerId(1), "Kaalia", vec![]);
            let mut events = Vec::new();
            crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Exile, &mut events);
            (state, cmd_id, events)
        };

        let (mut alive, cmd_id, mut events) = build();
        check_state_based_actions(&mut alive, &mut events);
        assert!(
            matches!(
                alive.waiting_for,
                WaitingFor::CommanderZoneChoice {
                    player: PlayerId(1),
                    commander_id,
                    current_zone: Zone::Exile,
                } if commander_id == cmd_id
            ),
            "control: with its owner in the game this board DOES park the choice; got {:?}",
            alive.waiting_for
        );

        let (mut departed, cmd_id, mut events) = build();
        crate::game::elimination::eliminate_player(
            &mut departed,
            PlayerId(1),
            crate::types::events::LossReason::Conceded,
            &mut events,
        );
        assert_eq!(
            departed.objects[&cmd_id].zone,
            Zone::Exile,
            "reach-guard: CR 800.4a leaves the owned commander in exile, so every conjunct \
             except liveness still admits it"
        );
        assert!(
            departed.players.iter().filter(|p| !p.is_eliminated).count() >= 2,
            "reach-guard: the game must continue past the departure, or the SBA loop ends \
             before it reaches the CR 903.9a check"
        );

        check_state_based_actions(&mut departed, &mut events);
        assert!(
            !matches!(departed.waiting_for, WaitingFor::CommanderZoneChoice { .. }),
            "CR 800.4a: the departed owner receives no priority and makes no choice; got {:?}",
            departed.waiting_for
        );
    }

    #[test]
    fn token_command_zone_roles_are_not_sba_eligible() {
        let mut state = setup_commander_game();
        let commander = create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Malformed Commander Copy",
            vec![],
        );
        let signature_card_id = CardId(state.next_object_id);
        let signature_spell = create_object(
            &mut state,
            signature_card_id,
            PlayerId(1),
            "Malformed Signature Copy".to_string(),
            Zone::Exile,
        );
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, commander, Zone::Graveyard, &mut events);
        state.objects.get_mut(&commander).unwrap().is_token = true;
        let signature = state.objects.get_mut(&signature_spell).unwrap();
        signature.is_token = true;
        signature.mark_signature_spell();

        assert!(
            commander_eligible_for_zone_return(&state).is_none(),
            "CR 903.3: tokens with copied command-zone roles are not eligible"
        );
    }

    #[test]
    fn token_command_zone_roles_cease_without_blocking_sba_progress() {
        use crate::game::sba::check_state_based_actions;
        use crate::types::game_state::WaitingFor;

        let mut state = setup_commander_game();
        let commander = create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Malformed Commander Copy",
            vec![],
        );
        let signature_card_id = CardId(state.next_object_id);
        let signature_spell = create_object(
            &mut state,
            signature_card_id,
            PlayerId(1),
            "Malformed Signature Copy".to_string(),
            Zone::Exile,
        );
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, commander, Zone::Graveyard, &mut events);
        state.objects.get_mut(&commander).unwrap().is_token = true;
        let signature = state.objects.get_mut(&signature_spell).unwrap();
        signature.is_token = true;
        signature.mark_signature_spell();

        check_state_based_actions(&mut state, &mut events);

        assert!(
            !matches!(state.waiting_for, WaitingFor::CommanderZoneChoice { .. }),
            "malformed token roles must not create an unreachable commander choice"
        );
        assert!(
            !state.objects.contains_key(&commander)
                && !state.objects.contains_key(&signature_spell),
            "CR 704.5d: token copies outside the battlefield must cease to exist"
        );
    }

    #[test]
    fn non_token_commander_and_signature_spell_remain_sba_eligible() {
        use crate::game::sba::check_state_based_actions;
        use crate::types::game_state::WaitingFor;

        let mut commander_state = setup_commander_game();
        let commander = create_commander_in_command_zone(
            &mut commander_state,
            PlayerId(0),
            "Commander",
            vec![],
        );
        let mut commander_events = Vec::new();
        crate::game::zones::move_to_zone(
            &mut commander_state,
            commander,
            Zone::Graveyard,
            &mut commander_events,
        );
        check_state_based_actions(&mut commander_state, &mut commander_events);
        assert!(matches!(
            commander_state.waiting_for,
            WaitingFor::CommanderZoneChoice {
                commander_id,
                current_zone: Zone::Graveyard,
                ..
            } if commander_id == commander
        ));

        let mut signature_state = setup_commander_game();
        let signature_card_id = CardId(signature_state.next_object_id);
        let signature_spell = create_object(
            &mut signature_state,
            signature_card_id,
            PlayerId(1),
            "Signature Spell".to_string(),
            Zone::Exile,
        );
        signature_state
            .objects
            .get_mut(&signature_spell)
            .unwrap()
            .mark_signature_spell();
        let mut signature_events = Vec::new();
        check_state_based_actions(&mut signature_state, &mut signature_events);
        assert!(matches!(
            signature_state.waiting_for,
            WaitingFor::CommanderZoneChoice {
                commander_id,
                current_zone: Zone::Exile,
                ..
            } if commander_id == signature_spell
        ));
    }

    // --- Control-Condition Phasing Tests (CR 702.26b) ---

    #[test]
    fn phased_out_commander_excluded_from_control_conditions() {
        use crate::game::game_object::PhaseOutCause;
        use crate::game::phasing::phase_out_object;

        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(0), "Kaalia", vec![]);
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Battlefield, &mut events);

        // Phased in: both "you control a commander" conditions hold.
        assert!(controls_any_commander(&state, PlayerId(0)));
        assert!(controls_own_commander(&state, PlayerId(0)));

        // CR 702.26b: a phased-out commander is treated as though it does not exist.
        phase_out_object(&mut state, cmd_id, PhaseOutCause::Directly, &mut events);
        assert!(!controls_any_commander(&state, PlayerId(0)));
        assert!(!controls_own_commander(&state, PlayerId(0)));
    }

    // --- Commander Color Identity Helper Tests ---

    #[test]
    fn commander_color_identity_empty_without_commander() {
        // CR 903.4f: No commander → empty identity (quality undefined).
        let state = setup_commander_game();
        assert!(commander_color_identity(&state, PlayerId(0)).is_empty());
    }

    #[test]
    fn commander_color_identity_unions_color_and_mana_cost() {
        // CR 903.4: Identity = commander color + mana-cost colors. A blue commander
        // whose printed mana cost has a red symbol reports exactly {U, R}: the red
        // comes only from `base_mana_cost` (the fallback reads printed
        // characteristics, CR 903.4a), so dropping that loop fails this test.
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Niv-Mizzet",
            vec![ManaColor::Blue],
        );
        let printed_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Red],
            generic: 1,
        };
        let cmd = state.objects.get_mut(&cmd_id).unwrap();
        cmd.mana_cost = printed_cost.clone();
        cmd.base_mana_cost = printed_cost;

        let identity = commander_color_identity(&state, PlayerId(0));
        assert_eq!(identity.len(), 2);
        assert!(identity.contains(&ManaColor::Blue));
        assert!(identity.contains(&ManaColor::Red));
    }

    #[test]
    fn commander_color_identity_prefers_registered_card_identity() {
        let mut state = setup_commander_game();
        state.deck_pools.push(PlayerDeckPool {
            player: PlayerId(0),
            current_commander: std::sync::Arc::new(vec![DeckEntry {
                card: CardFace {
                    color_identity: vec![
                        ManaColor::White,
                        ManaColor::Blue,
                        ManaColor::Black,
                        ManaColor::Red,
                        ManaColor::Green,
                    ],
                    ..CardFace::default()
                },
                count: 1,
            }]),
            ..PlayerDeckPool::default()
        });
        create_commander_in_command_zone(&mut state, PlayerId(0), "Ramos", vec![]);

        let identity = commander_color_identity(&state, PlayerId(0));
        assert_eq!(
            identity,
            vec![
                ManaColor::White,
                ManaColor::Blue,
                ManaColor::Black,
                ManaColor::Red,
                ManaColor::Green,
            ]
        );
    }

    #[test]
    fn commander_color_identity_merges_partner_commanders() {
        // CR 903.4: Two commanders union their identities.
        let mut state = setup_commander_game();
        create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Partner A",
            vec![ManaColor::White],
        );
        create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Partner B",
            vec![ManaColor::Black],
        );

        let identity = commander_color_identity(&state, PlayerId(0));
        assert_eq!(identity.len(), 2);
        assert!(identity.contains(&ManaColor::White));
        assert!(identity.contains(&ManaColor::Black));
    }

    /// A registered pool commander with an explicit identity, no live object.
    fn register_pool_commander(
        state: &mut GameState,
        player: PlayerId,
        color_identity: Vec<ManaColor>,
    ) {
        state.deck_pools.push(PlayerDeckPool {
            player,
            current_commander: Arc::new(vec![DeckEntry {
                card: CardFace {
                    color_identity,
                    ..CardFace::default()
                },
                count: 1,
            }]),
            ..PlayerDeckPool::default()
        });
    }

    #[test]
    fn defined_identity_is_none_without_commander() {
        // CR 903.4f: no commander -> the identity quality is undefined.
        let state = setup_commander_game();
        assert_eq!(defined_commander_color_identity(&state, PlayerId(0)), None);
    }

    #[test]
    fn defined_identity_is_none_with_an_empty_registered_pool() {
        // CR 903.4f: production registers a `PlayerDeckPool` for every seat (see
        // deck_loading), so in a game without commanders the pool exists but its
        // `current_commander` is empty. That is "no commander" (undefined), never
        // a colorless commander (a defined, empty identity): dropping the
        // non-empty-pool guard would make this `Some(vec![])`.
        let mut state = setup_commander_game();
        state.deck_pools.push(PlayerDeckPool {
            player: PlayerId(0),
            ..PlayerDeckPool::default()
        });
        assert!(state.deck_pools[0].current_commander.is_empty());
        assert_eq!(defined_commander_color_identity(&state, PlayerId(0)), None);
    }

    #[test]
    fn defined_identity_is_some_empty_for_colorless_commander_object() {
        // CR 903.4: a colorless commander has a defined identity with no colors,
        // distinct from "no commander" (CR 903.4f).
        let mut state = setup_commander_game();
        create_commander_in_command_zone(&mut state, PlayerId(0), "Kozilek", vec![]);
        assert_eq!(
            defined_commander_color_identity(&state, PlayerId(0)),
            Some(vec![])
        );
        // The legacy accessor still flattens both cases to an empty vector.
        assert!(commander_color_identity(&state, PlayerId(0)).is_empty());
    }

    #[test]
    fn defined_identity_ignores_other_players_commanders() {
        let mut state = setup_commander_game();
        create_commander_in_command_zone(
            &mut state,
            PlayerId(1),
            "Opponent",
            vec![ManaColor::Green],
        );
        assert_eq!(defined_commander_color_identity(&state, PlayerId(0)), None);
        assert_eq!(
            defined_commander_color_identity(&state, PlayerId(1)),
            Some(vec![ManaColor::Green])
        );
    }

    #[test]
    fn registered_colorless_commander_ignores_current_object_color() {
        // CR 903.4a: a painted (layer-modified) color on a registered colorless
        // commander's object never leaks into its identity. The pool branch itself is
        // discriminated by registered_colorless_commander_without_object_is_defined_empty.
        let mut state = setup_commander_game();
        register_pool_commander(&mut state, PlayerId(0), vec![]);
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(0), "Kozilek", vec![]);
        state.objects.get_mut(&cmd_id).unwrap().color = vec![ManaColor::Black];

        assert_eq!(
            defined_commander_color_identity(&state, PlayerId(0)),
            Some(vec![])
        );
    }

    #[test]
    fn registered_colorless_commander_without_object_is_defined_empty() {
        // CR 903.4a + CR 903.4f: with only the pool registered (no live commander
        // object to fall back on), a colorless commander is Some(empty), not None.
        // This discriminates the pool branch from the object fallback.
        let mut state = setup_commander_game();
        register_pool_commander(&mut state, PlayerId(0), vec![]);

        assert_eq!(
            defined_commander_color_identity(&state, PlayerId(0)),
            Some(vec![])
        );
    }

    #[test]
    fn defined_identity_merges_partners() {
        // CR 702.124c: partner commanders combine their identities.
        let mut state = setup_commander_game();
        create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Partner A",
            vec![ManaColor::White],
        );
        create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Partner B",
            vec![ManaColor::Black],
        );

        let identity = defined_commander_color_identity(&state, PlayerId(0)).unwrap();
        assert_eq!(identity.len(), 2);
        assert!(identity.contains(&ManaColor::White));
        assert!(identity.contains(&ManaColor::Black));
    }

    #[test]
    fn poolless_commander_identity_reads_printed_not_layered_color() {
        // CR 903.4a + CR 613.1e: a layer-5 color change (or a changed mana cost)
        // on the commander object does not change its color identity.
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(0), "Kozilek", vec![]);
        let obj = state.objects.get_mut(&cmd_id).unwrap();
        obj.base_color = vec![];
        obj.base_mana_cost = ManaCost::generic(3);
        obj.color = vec![ManaColor::Blue];
        obj.mana_cost = ManaCost::Cost {
            shards: vec![ManaCostShard::Blue],
            generic: 0,
        };
        obj.base_characteristics_initialized = true;

        assert_eq!(
            defined_commander_color_identity(&state, PlayerId(0)),
            Some(vec![])
        );
    }

    #[test]
    fn commander_creature_types_empty_without_commander() {
        // CR 903.3: No commander designated → empty creature-type set.
        let state = setup_commander_game();
        assert!(commander_creature_types(&state, PlayerId(0)).is_empty());
    }

    #[test]
    fn commander_creature_types_returns_live_commander_subtypes() {
        // CR 205.3m: a creature commander contributes its subtypes as creature types.
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Elf Lord",
            vec![ManaColor::Green],
        );
        state.objects.get_mut(&cmd_id).unwrap().card_types.subtypes =
            vec!["Elf".to_string(), "Warrior".to_string()];

        let types = commander_creature_types(&state, PlayerId(0));
        assert_eq!(types.len(), 2);
        assert!(types.iter().any(|t| t.eq_ignore_ascii_case("Elf")));
        assert!(types.iter().any(|t| t.eq_ignore_ascii_case("Warrior")));
    }

    #[test]
    fn commander_creature_types_merges_partner_commanders() {
        // CR 205.3m + CR 903.3: partner commanders union their creature-type sets.
        let mut state = setup_commander_game();
        let a = create_commander_in_command_zone(&mut state, PlayerId(0), "Partner A", vec![]);
        state.objects.get_mut(&a).unwrap().card_types.subtypes = vec!["Elf".to_string()];
        let b = create_commander_in_command_zone(&mut state, PlayerId(0), "Partner B", vec![]);
        state.objects.get_mut(&b).unwrap().card_types.subtypes = vec!["Goblin".to_string()];

        let types = commander_creature_types(&state, PlayerId(0));
        assert_eq!(types.len(), 2);
        assert!(types.iter().any(|t| t.eq_ignore_ascii_case("Elf")));
        assert!(types.iter().any(|t| t.eq_ignore_ascii_case("Goblin")));
    }

    #[test]
    fn commander_creature_types_ignores_noncreature_commander() {
        // CR 205.3m: creature types only belong to creatures. A Vehicle commander
        // (permitted by CR 903.3) that is not a creature contributes no creature
        // types.
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(0), "Vehicle", vec![]);
        let obj = state.objects.get_mut(&cmd_id).unwrap();
        obj.card_types.core_types = vec![CoreType::Artifact];
        obj.card_types.subtypes = vec!["Vehicle".to_string()];

        assert!(commander_creature_types(&state, PlayerId(0)).is_empty());
    }

    // --- Deck Validation Tests ---

    #[test]
    fn validate_commander_deck_correct() {
        let identity = vec![ManaColor::Red, ManaColor::White];
        let names: Vec<String> = (0..100).map(|i| format!("Card {}", i)).collect();
        let mut color_map = HashMap::new();
        color_map.insert("Card 0".to_string(), vec![ManaColor::Red]);
        color_map.insert("Card 1".to_string(), vec![ManaColor::White]);

        let result = validate_commander_deck(&identity, &names, &color_map, &HashMap::new(), 100);
        assert!(result.is_ok());
    }

    #[test]
    fn validate_commander_deck_wrong_size() {
        let identity = vec![ManaColor::Red];
        let names: Vec<String> = (0..60).map(|i| format!("Card {}", i)).collect();
        let color_map = HashMap::new();

        let result = validate_commander_deck(&identity, &names, &color_map, &HashMap::new(), 100);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors[0].contains("100 cards"));
    }

    #[test]
    fn validate_commander_deck_non_singleton() {
        let identity = vec![ManaColor::Red];
        let mut names: Vec<String> = (0..98).map(|i| format!("Card {}", i)).collect();
        names.push("Duplicate Card".to_string());
        names.push("Duplicate Card".to_string());
        let color_map = HashMap::new();

        let result = validate_commander_deck(&identity, &names, &color_map, &HashMap::new(), 100);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.iter().any(|e| e.contains("Duplicate Card")));
    }

    #[test]
    fn validate_commander_deck_basic_lands_exempt_from_singleton() {
        let identity = vec![ManaColor::Red];
        let mut names: Vec<String> = (0..90).map(|i| format!("Card {}", i)).collect();
        // Add 10 Mountains (basic land)
        for _ in 0..10 {
            names.push("Mountain".to_string());
        }
        let color_map = HashMap::new();

        let result = validate_commander_deck(&identity, &names, &color_map, &HashMap::new(), 100);
        assert!(result.is_ok());
    }

    #[test]
    fn validate_commander_deck_wrong_colors() {
        let identity = vec![ManaColor::Red];
        let names: Vec<String> = (0..100).map(|i| format!("Card {}", i)).collect();
        let mut color_map = HashMap::new();
        color_map.insert("Card 0".to_string(), vec![ManaColor::Blue]); // off-identity

        let result = validate_commander_deck(&identity, &names, &color_map, &HashMap::new(), 100);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors.iter().any(|e| e.contains("Card 0")));
    }

    #[test]
    fn validate_commander_deck_mana_cost_outside_identity() {
        // CR 903.4: A card with red mana cost should fail in a mono-white deck.
        let identity = vec![ManaColor::White];
        let names: Vec<String> = (0..100).map(|i| format!("Card {}", i)).collect();
        let color_map = HashMap::new();
        let mut mana_cost_map = HashMap::new();
        mana_cost_map.insert(
            "Card 0".to_string(),
            ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            },
        );

        let result = validate_commander_deck(&identity, &names, &color_map, &mana_cost_map, 100);
        assert!(result.is_err());
        let errors = result.unwrap_err();
        assert!(errors
            .iter()
            .any(|e| e.contains("Card 0") && e.contains("mana cost")));
    }

    #[test]
    fn validate_commander_deck_mana_cost_within_identity() {
        // CR 903.4: A card with red mana cost should pass in a R/W deck.
        let identity = vec![ManaColor::Red, ManaColor::White];
        let names: Vec<String> = (0..100).map(|i| format!("Card {}", i)).collect();
        let color_map = HashMap::new();
        let mut mana_cost_map = HashMap::new();
        mana_cost_map.insert(
            "Card 0".to_string(),
            ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 0,
            },
        );

        let result = validate_commander_deck(&identity, &names, &color_map, &mana_cost_map, 100);
        assert!(result.is_ok());
    }

    // --- Integration Tests ---

    #[test]
    fn integration_commander_cast_from_command_zone_with_tax() {
        use crate::game::casting::handle_cast_spell;
        use crate::types::ability::{AbilityDefinition, AbilityKind, Effect};
        use crate::types::game_state::WaitingFor;
        use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
        use crate::types::phase::Phase;

        let mut state = setup_commander_game();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.turn_number = 2;

        // Create commander in command zone
        let cmd_id = create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Kaalia",
            vec![ManaColor::Red, ManaColor::White, ManaColor::Black],
        );
        let card_id = state.objects[&cmd_id].card_id;

        // Give the commander a mana cost and an ability
        {
            let obj = state.objects.get_mut(&cmd_id).unwrap();
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 2,
            };
            Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Unimplemented {
                    name: "Commander".to_string(),
                    description: None,
                },
            ));
        }

        // Give player mana to cast (1R + 2 generic = 3 total for first cast)
        let player_data = state
            .players
            .iter_mut()
            .find(|p| p.id == PlayerId(0))
            .unwrap();
        for _ in 0..3 {
            player_data.mana_pool.add(ManaUnit {
                color: ManaType::Red,
                source_id: crate::types::identifiers::ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: Vec::new(),
                grants: vec![],
                expiry: None,
            });
        }

        let mut events = Vec::new();
        let result = handle_cast_spell(&mut state, PlayerId(0), cmd_id, card_id, &mut events);
        assert!(
            result.is_ok(),
            "First cast from command zone should succeed"
        );
        assert!(matches!(result.unwrap(), WaitingFor::Priority { .. }));

        // Commander tax should be 2 after first cast (for next cast)
        assert_eq!(commander_tax(&state, cmd_id), 2);
        assert_eq!(
            commander_casts_from_command_zone(&state, PlayerId(0)),
            1,
            "CR 903.8: cast-from-command-zone count must include committed casts"
        );
    }

    /// CR 903.8: `commander_casts_from_command_zone` must count casts after the
    /// commander has left the command zone (stack or battlefield), not only while
    /// the recorded object id still looks like a command-zone commander.
    #[test]
    fn integration_commander_cast_count_survives_battlefield_resolution() {
        use crate::game::casting::handle_cast_spell;
        use crate::types::ability::{AbilityDefinition, AbilityKind, Effect};
        use crate::types::game_state::WaitingFor;
        use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
        use crate::types::phase::Phase;

        let mut state = setup_commander_game();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.turn_number = 2;

        let cmd_id = create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Kaalia",
            vec![ManaColor::Red, ManaColor::White, ManaColor::Black],
        );
        let card_id = state.objects[&cmd_id].card_id;
        {
            let obj = state.objects.get_mut(&cmd_id).unwrap();
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::Red],
                generic: 2,
            };
            Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Unimplemented {
                    name: "Commander".to_string(),
                    description: None,
                },
            ));
        }

        let player_data = state
            .players
            .iter_mut()
            .find(|p| p.id == PlayerId(0))
            .unwrap();
        for _ in 0..3 {
            player_data.mana_pool.add(ManaUnit {
                color: ManaType::Red,
                source_id: crate::types::identifiers::ObjectId(0),
                pip_id: crate::types::mana::ManaPipId(0),
                supertype: None,
                source_could_produce_two_or_more_colors: false,
                restrictions: Vec::new(),
                grants: vec![],
                expiry: None,
            });
        }

        let mut events = Vec::new();
        handle_cast_spell(&mut state, PlayerId(0), cmd_id, card_id, &mut events)
            .expect("cast commander from command zone");

        assert_eq!(commander_casts_from_command_zone(&state, PlayerId(0)), 1);
        assert_eq!(state.objects[&cmd_id].zone, Zone::Stack);

        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Battlefield, &mut events);
        assert_eq!(state.objects[&cmd_id].zone, Zone::Battlefield);

        assert_eq!(
            commander_casts_from_command_zone(&state, PlayerId(0)),
            1,
            "cast count must persist after commander resolves to the battlefield"
        );

        // Regression guard: cast counts must not depend on `is_commander` still
        // being stamped on the object (deck rehydration / copy paths can clear it).
        state.objects.get_mut(&cmd_id).unwrap().is_commander = false;
        assert_eq!(
            commander_casts_from_command_zone(&state, PlayerId(0)),
            1,
            "cast count must not require is_commander on the recorded object id"
        );
    }

    /// CR 107.4f + CR 601.2h: Casting a Phyrexian commander with insufficient colored
    /// mana must pause at `PhyrexianPayment` with `LifeOnly` rather than silently
    /// deducting 2 life per shard (issue #704). The caster confirms with `PayLife`
    /// to finalize the cast, and life drops by exactly 2 per Phyrexian shard.
    #[test]
    fn integration_phyrexian_commander_with_insufficient_mana_pauses_for_consent() {
        use crate::game::engine::apply_as_current;
        use crate::types::ability::{AbilityDefinition, AbilityKind, Effect};
        use crate::types::actions::GameAction;
        use crate::types::game_state::{ShardChoice, ShardOptions, WaitingFor};
        use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
        use crate::types::phase::Phase;

        let mut state = setup_commander_game();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.turn_number = 2;

        // Create a black Phyrexian commander with cost {1}{B/P} (Sheoldred-like).
        let cmd_id = create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Phyrexian Commander Stand-In",
            vec![ManaColor::Black],
        );
        let card_id = state.objects[&cmd_id].card_id;
        {
            let obj = state.objects.get_mut(&cmd_id).unwrap();
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::PhyrexianBlack],
                generic: 1,
            };
            Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Unimplemented {
                    name: "Commander".to_string(),
                    description: None,
                },
            ));
        }

        // Give the caster 1 colorless mana (covers the generic shard) and no black
        // mana — so the {B/P} shard's only viable payment is 2 life.
        let player_data = state
            .players
            .iter_mut()
            .find(|p| p.id == PlayerId(0))
            .unwrap();
        player_data.mana_pool.add(ManaUnit {
            color: ManaType::Colorless,
            source_id: crate::types::identifiers::ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });
        player_data.life = 20;
        let life_before = state.players[0].life;

        // Announce the cast — engine must surface a LifeOnly Phyrexian pause.
        let cast = GameAction::CastSpell {
            object_id: cmd_id,
            card_id,
            targets: Vec::new(),

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        };
        let result = apply_as_current(&mut state, cast).expect("announce commander cast");
        match &result.waiting_for {
            WaitingFor::PhyrexianPayment { shards, .. } => {
                assert_eq!(shards.len(), 1);
                assert!(
                    matches!(shards[0].options, ShardOptions::LifeOnly),
                    "CR 107.4f: no black mana available → shard is LifeOnly"
                );
            }
            other => panic!("expected PhyrexianPayment (LifeOnly), got {other:?}"),
        }
        assert_eq!(
            state.players[0].life, life_before,
            "CR 601.2h: life must not be deducted before the caster confirms (issue #704)"
        );

        // Submit PayLife — cast finalizes, life drops by 2.
        let submit = GameAction::SubmitPhyrexianChoices {
            choices: vec![ShardChoice::PayLife],
        };
        apply_as_current(&mut state, submit).expect("submit PayLife");

        assert_eq!(
            state.players[0].life,
            life_before - 2,
            "CR 118.3b: PayLife must deduct exactly 2 life"
        );
        assert!(
            state.stack.iter().any(|s| s.source_id == cmd_id),
            "CR 601.2a: cast must reach the stack after confirmed payment"
        );
    }

    /// CR 601.2h + issue #704: At a Phyrexian `LifeOnly` pause, the caster's right to
    /// refuse the cast is exercised by submitting `CancelCast`. The cast rolls back —
    /// life is unchanged, the stack is unchanged, and the commander returns to the
    /// command zone — and the engine returns to `Priority`.
    #[test]
    fn integration_phyrexian_commander_cancel_preserves_life() {
        use crate::game::engine::apply_as_current;
        use crate::types::ability::{AbilityDefinition, AbilityKind, Effect};
        use crate::types::actions::GameAction;
        use crate::types::game_state::{ShardOptions, WaitingFor};
        use crate::types::mana::{ManaCost, ManaCostShard, ManaType, ManaUnit};
        use crate::types::phase::Phase;

        let mut state = setup_commander_game();
        state.phase = Phase::PreCombatMain;
        state.active_player = PlayerId(0);
        state.priority_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        state.turn_number = 2;

        let cmd_id = create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Phyrexian Commander Stand-In",
            vec![ManaColor::Black],
        );
        let card_id = state.objects[&cmd_id].card_id;
        {
            let obj = state.objects.get_mut(&cmd_id).unwrap();
            obj.mana_cost = ManaCost::Cost {
                shards: vec![ManaCostShard::PhyrexianBlack],
                generic: 1,
            };
            Arc::make_mut(&mut obj.abilities).push(AbilityDefinition::new(
                AbilityKind::Spell,
                Effect::Unimplemented {
                    name: "Commander".to_string(),
                    description: None,
                },
            ));
        }

        let player_data = state
            .players
            .iter_mut()
            .find(|p| p.id == PlayerId(0))
            .unwrap();
        player_data.mana_pool.add(ManaUnit {
            color: ManaType::Colorless,
            source_id: crate::types::identifiers::ObjectId(0),
            pip_id: crate::types::mana::ManaPipId(0),
            supertype: None,
            source_could_produce_two_or_more_colors: false,
            restrictions: Vec::new(),
            grants: vec![],
            expiry: None,
        });
        player_data.life = 20;
        let life_before = state.players[0].life;
        let stack_len_before = state.stack.len();

        let cast = GameAction::CastSpell {
            object_id: cmd_id,
            card_id,
            targets: Vec::new(),

            payment_mode: crate::types::game_state::CastPaymentMode::Auto,
        };
        let result = apply_as_current(&mut state, cast).expect("announce commander cast");
        assert!(matches!(
            &result.waiting_for,
            WaitingFor::PhyrexianPayment { shards, .. }
                if shards.len() == 1 && matches!(shards[0].options, ShardOptions::LifeOnly)
        ));

        // CR 601.2h + issue #704: caster refuses the life payment via CancelCast.
        let result = apply_as_current(&mut state, GameAction::CancelCast).expect("cancel cast");

        assert_eq!(
            state.players[0].life, life_before,
            "CR 601.2h: cancelled cast must not deduct life"
        );
        assert_eq!(
            state.stack.len(),
            stack_len_before,
            "CR 601.2 + CR 734.1: cancelled cast must not leave the spell on the stack"
        );
        assert_eq!(
            state.objects[&cmd_id].zone,
            Zone::Command,
            "CR 903.9: commander returns to the command zone on cancel"
        );
        assert!(matches!(
            result.waiting_for,
            WaitingFor::Priority { player } if player == PlayerId(0)
        ));
    }

    #[test]
    fn integration_commander_sba_offers_zone_choice_on_death() {
        use crate::game::sba::check_state_based_actions;
        use crate::types::game_state::WaitingFor;

        let mut state = setup_commander_game();

        // Create commander on the battlefield
        let cmd_id = create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Kaalia",
            vec![ManaColor::Red],
        );

        // Move commander to battlefield, then to graveyard (simulating death)
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Battlefield, &mut events);
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Graveyard, &mut events);

        // Commander should be in graveyard (no auto-redirect)
        assert_eq!(state.objects[&cmd_id].zone, Zone::Graveyard);

        // Run SBA — should pause with CommanderZoneChoice
        events.clear();
        check_state_based_actions(&mut state, &mut events);

        match &state.waiting_for {
            WaitingFor::CommanderZoneChoice {
                player,
                commander_id,
                current_zone,
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*commander_id, cmd_id);
                assert_eq!(*current_zone, Zone::Graveyard);
            }
            other => panic!("Expected CommanderZoneChoice, got {:?}", other),
        }
    }

    #[test]
    fn integration_commander_zone_choice_accept_moves_to_command() {
        use crate::game::sba::check_state_based_actions;
        use crate::types::actions::GameAction;
        use crate::types::game_state::WaitingFor;

        let mut state = setup_commander_game();
        state.active_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let cmd_id = create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Kaalia",
            vec![ManaColor::Red],
        );

        // Move to battlefield then graveyard
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Battlefield, &mut events);
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Graveyard, &mut events);

        // Run SBA to get the choice
        check_state_based_actions(&mut state, &mut events);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::CommanderZoneChoice { .. }
        ));

        // Accept the choice via the engine
        let result = crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: true },
        );
        assert!(result.is_ok());

        // Commander should now be in the command zone
        assert_eq!(state.objects[&cmd_id].zone, Zone::Command);
    }

    #[test]
    fn integration_commander_zone_choice_decline_leaves_in_graveyard() {
        use crate::game::sba::check_state_based_actions;
        use crate::types::actions::GameAction;
        use crate::types::game_state::WaitingFor;

        let mut state = setup_commander_game();
        state.active_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let cmd_id = create_commander_in_command_zone(
            &mut state,
            PlayerId(0),
            "Kaalia",
            vec![ManaColor::Red],
        );

        // Move to battlefield then graveyard
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Battlefield, &mut events);
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Graveyard, &mut events);

        // Run SBA to get the choice
        check_state_based_actions(&mut state, &mut events);
        assert!(matches!(
            state.waiting_for,
            WaitingFor::CommanderZoneChoice { .. }
        ));

        // Decline the choice
        let result = crate::game::engine::apply(
            &mut state,
            PlayerId(0),
            GameAction::DecideOptionalEffect { accept: false },
        );
        assert!(result.is_ok());

        // Commander should remain in graveyard
        assert_eq!(state.objects[&cmd_id].zone, Zone::Graveyard);
    }

    #[test]
    fn integration_non_commander_format_no_redirection() {
        let mut state = crate::types::game_state::GameState::new_two_player(42);

        // Create a regular creature on the battlefield
        let obj_id = create_object(
            &mut state,
            CardId(50),
            PlayerId(0),
            "Bear".to_string(),
            Zone::Battlefield,
        );

        // Move to graveyard -- should go to graveyard normally (not redirected)
        let mut events = Vec::new();
        crate::game::zones::move_to_zone(&mut state, obj_id, Zone::Graveyard, &mut events);
        assert_eq!(state.objects[&obj_id].zone, Zone::Graveyard);
    }

    #[test]
    fn integration_deck_loading_creates_commander_in_command_zone() {
        use crate::game::deck_loading::create_commander_from_card_face;
        use crate::types::ability::PtValue;
        use crate::types::card::CardFace;
        use crate::types::card_type::CardType;

        let mut state = setup_commander_game();
        let face = CardFace {
            name: "Kaalia of the Vast".to_string(),
            mana_cost: ManaCost::Cost {
                shards: vec![
                    ManaCostShard::Red,
                    ManaCostShard::White,
                    ManaCostShard::Black,
                ],
                generic: 1,
            },
            card_type: CardType {
                supertypes: vec![crate::types::card_type::Supertype::Legendary],
                core_types: vec![CoreType::Creature],
                subtypes: vec!["Human".to_string(), "Cleric".to_string()],
            },
            power: Some(PtValue::Fixed(2)),
            toughness: Some(PtValue::Fixed(2)),
            loyalty: None,
            defense: None,
            oracle_text: None,
            non_ability_text: None,
            flavor_name: None,
            keywords: vec![crate::types::keywords::Keyword::Flying],
            abilities: vec![],
            triggers: vec![],
            static_abilities: vec![],
            replacements: vec![],
            cleave_variant: None,
            color_override: None,
            color_identity: vec![],
            scryfall_oracle_id: None,
            modal: None,
            additional_cost: None,
            strive_cost: None,
            casting_restrictions: vec![],
            casting_options: vec![],
            solve_condition: None,
            parse_warnings: vec![],
            brawl_commander: false,
            is_commander: true,
            is_oathbreaker: false,
            deck_copy_limit: None,
            deck_size_override: None,
            pregame_color_choice: None,
            metadata: Default::default(),
            rarities: Default::default(),
            attraction_lights: vec![],
        };

        let obj_id = create_commander_from_card_face(&mut state, &face, PlayerId(0));
        let obj = &state.objects[&obj_id];

        assert_eq!(obj.zone, Zone::Command);
        assert!(obj.is_commander);
        assert_eq!(obj.name, "Kaalia of the Vast");
        assert_eq!(
            obj.color,
            vec![ManaColor::Red, ManaColor::White, ManaColor::Black]
        );
    }

    // --- Commander Lethal Headroom Tests (CR 903.10a) ---

    fn move_commander_to_battlefield(state: &mut GameState, cmd_id: ObjectId) {
        let obj = state.objects.get_mut(&cmd_id).unwrap();
        obj.zone = Zone::Battlefield;
    }

    #[test]
    fn lethal_headroom_none_for_non_commander_format() {
        let mut state = GameState::new(FormatConfig::free_for_all(), 2, 42);
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(0), "Cmd", vec![]);
        move_commander_to_battlefield(&mut state, cmd_id);
        assert_eq!(
            commander_lethal_headroom(&state, PlayerId(1), cmd_id),
            None,
            "Formats without commander_damage_threshold must return None"
        );
    }

    #[test]
    fn lethal_headroom_none_for_non_commander_object() {
        let mut state = setup_commander_game();
        let card_id = CardId(state.next_object_id);
        let obj_id = create_object(
            &mut state,
            card_id,
            PlayerId(0),
            "NotACommander".to_string(),
            Zone::Battlefield,
        );
        assert_eq!(
            commander_lethal_headroom(&state, PlayerId(1), obj_id),
            None,
            "Non-commander objects must return None even in commander format"
        );
    }

    #[test]
    fn lethal_headroom_full_when_no_damage_dealt() {
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(0), "Cmd", vec![]);
        move_commander_to_battlefield(&mut state, cmd_id);
        assert_eq!(
            commander_lethal_headroom(&state, PlayerId(1), cmd_id),
            Some(21),
            "Pristine defender has full 21-damage headroom"
        );
    }

    #[test]
    fn lethal_headroom_partial_after_damage() {
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(0), "Cmd", vec![]);
        move_commander_to_battlefield(&mut state, cmd_id);
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: cmd_id,
            damage: 18,
        });
        assert_eq!(
            commander_lethal_headroom(&state, PlayerId(1), cmd_id),
            Some(3),
            "18 prior damage leaves 3 headroom (21 - 18)"
        );
    }

    #[test]
    fn lethal_headroom_saturates_at_zero_when_over_threshold() {
        let mut state = setup_commander_game();
        let cmd_id = create_commander_in_command_zone(&mut state, PlayerId(0), "Cmd", vec![]);
        move_commander_to_battlefield(&mut state, cmd_id);
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: cmd_id,
            damage: 30,
        });
        assert_eq!(
            commander_lethal_headroom(&state, PlayerId(1), cmd_id),
            Some(0),
            "Over-threshold damage saturates to 0, not negative wrap"
        );
    }

    #[test]
    fn lethal_headroom_filters_by_defender_and_commander() {
        let mut state = setup_commander_game();
        let cmd_a = create_commander_in_command_zone(&mut state, PlayerId(0), "A", vec![]);
        let cmd_b = create_commander_in_command_zone(&mut state, PlayerId(2), "B", vec![]);
        move_commander_to_battlefield(&mut state, cmd_a);
        move_commander_to_battlefield(&mut state, cmd_b);
        // Both commanders have dealt damage to player 1, but only cmd_a's counts toward cmd_a's headroom.
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: cmd_a,
            damage: 5,
        });
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(1),
            commander: cmd_b,
            damage: 15,
        });
        // Damage to player 3 must not count toward player 1's headroom either.
        state.commander_damage.push(CommanderDamageEntry {
            player: PlayerId(3),
            commander: cmd_a,
            damage: 19,
        });
        assert_eq!(
            commander_lethal_headroom(&state, PlayerId(1), cmd_a),
            Some(16),
            "Only damage from cmd_a to player 1 counts toward cmd_a's headroom vs player 1"
        );
    }

    // --- CR 903.9c: Merged/Melded Commander Zone Return Tests ---

    /// Helper: create a named creature on the battlefield with `is_commander` optionally set.
    fn make_creature(
        state: &mut GameState,
        owner: PlayerId,
        name: &str,
        is_commander: bool,
    ) -> ObjectId {
        let card_id = CardId(state.next_object_id);
        let id = create_object(state, card_id, owner, name.to_string(), Zone::Battlefield);
        let obj = state.objects.get_mut(&id).unwrap();
        obj.card_types.core_types.push(CoreType::Creature);
        obj.is_commander = is_commander;
        id
    }

    /// A hand arrival is not eligible for the CR 903.9a SBA path. CR 903.9b
    /// owns hand/library moves at the replacement boundary instead.
    #[test]
    fn merged_commander_hand_arrival_is_not_sba_eligible() {
        use crate::game::sba::check_state_based_actions;
        use crate::types::game_state::WaitingFor;

        let mut state = setup_commander_game();
        state.active_player = PlayerId(0);

        // Non-commander on battlefield (will merge on top as rider).
        let rider_id = make_creature(&mut state, PlayerId(0), "Trumpeting Gnarr", false);
        // Commander on battlefield (merge TARGET — keeps its ObjectId as survivor).
        let cmd_id = make_creature(&mut state, PlayerId(0), "Surrak Dragonclaw", true);

        // Merge rider on top of the commander — survivor stays as cmd_id (CR 731.2c).
        let mut events = Vec::new();
        crate::game::merge::merge_object_onto(
            &mut state,
            rider_id,
            cmd_id,
            crate::game::merge::MergeSide::Top,
            &mut events,
        );
        assert!(
            state.objects[&cmd_id].merged_components.contains(&rider_id),
            "rider is absorbed into the commander pile"
        );

        // Simulate a bounce effect: merged permanent goes to hand.
        events.clear();
        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Hand, &mut events);

        // Survivor (cmd_id, the commander) should now be in hand with is_commander intact.
        assert_eq!(state.objects[&cmd_id].zone, Zone::Hand);
        assert!(
            state.objects[&cmd_id].is_commander,
            "is_commander must survive the zone transition"
        );

        // CR 903.9a does not offer a post-arrival hand-zone choice.
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !matches!(
                state.waiting_for,
                WaitingFor::CommanderZoneChoice {
                    commander_id,
                    current_zone: Zone::Hand,
                    ..
                } if commander_id == cmd_id
            ),
            "CR 903.9a must not approximate the CR 903.9b hand replacement; got {:?}",
            state.waiting_for
        );
    }

    /// CR 903.9a regression: the retired hand-zone approximation must not
    /// produce an SBA `CommanderZoneChoice` for a merged survivor.
    #[test]
    fn merged_commander_hand_arrival_does_not_offer_sba_accept() {
        use crate::game::sba::check_state_based_actions;
        use crate::types::game_state::WaitingFor;

        let mut state = setup_commander_game();
        state.active_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let rider_id = make_creature(&mut state, PlayerId(0), "Trumpeting Gnarr", false);
        let cmd_id = make_creature(&mut state, PlayerId(0), "Surrak Dragonclaw", true);

        let mut events = Vec::new();
        crate::game::merge::merge_object_onto(
            &mut state,
            rider_id,
            cmd_id,
            crate::game::merge::MergeSide::Top,
            &mut events,
        );

        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Hand, &mut events);

        check_state_based_actions(&mut state, &mut events);
        assert!(
            !matches!(state.waiting_for, WaitingFor::CommanderZoneChoice { .. }),
            "CR 903.9a must not offer a hand-zone commander choice"
        );
        assert_eq!(
            state.objects[&cmd_id].zone,
            Zone::Hand,
            "the raw fixture move is not retroactively changed by an SBA"
        );
    }

    /// CR 903.9a regression: the retired hand-zone approximation must not
    /// produce an SBA decline prompt for a merged survivor.
    #[test]
    fn merged_commander_hand_arrival_does_not_offer_sba_decline() {
        use crate::game::sba::check_state_based_actions;
        use crate::types::game_state::WaitingFor;

        let mut state = setup_commander_game();
        state.active_player = PlayerId(0);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };

        let rider_id = make_creature(&mut state, PlayerId(0), "Trumpeting Gnarr", false);
        let cmd_id = make_creature(&mut state, PlayerId(0), "Surrak Dragonclaw", true);

        let mut events = Vec::new();
        crate::game::merge::merge_object_onto(
            &mut state,
            rider_id,
            cmd_id,
            crate::game::merge::MergeSide::Top,
            &mut events,
        );

        crate::game::zones::move_to_zone(&mut state, cmd_id, Zone::Hand, &mut events);
        check_state_based_actions(&mut state, &mut events);
        assert!(matches!(state.waiting_for, WaitingFor::Priority { .. }));
        assert_eq!(
            state.objects[&cmd_id].zone,
            Zone::Hand,
            "the raw fixture move remains in Hand without the retired SBA prompt"
        );
    }

    /// CR 903.9a regression: an absorbed commander component in hand is not
    /// picked up by the retired SBA approximation.
    ///
    /// Discriminating: the commander is the MERGING object, so it becomes an
    /// absorbed component routed exclusively through `merge::put_component_into_zone`
    /// (not `zones::move_to_zone`). If `put_component_into_zone` or
    /// `apply_zone_exit_cleanup` dropped `is_commander`, the setup assertion
    /// would fail.
    ///
    /// Setup:
    ///   host_id  = non-commander = TARGET  → survivor (keeps ObjectId, travels
    ///              through normal `move_to_zone`, ends in hand)
    ///   cmd_id   = commander     = MERGING → absorbed component (travels through
    ///              `put_component_into_zone`, ends in hand with is_commander intact)
    #[test]
    fn absorbed_commander_component_hand_arrival_is_not_sba_eligible() {
        use crate::game::sba::check_state_based_actions;
        use crate::types::game_state::WaitingFor;

        let mut state = setup_commander_game();
        state.active_player = PlayerId(0);

        // Non-commander is the TARGET — it keeps its ObjectId as the survivor
        // (CR 731.2c). It travels through move_to_zone on leave.
        let host_id = make_creature(&mut state, PlayerId(0), "Trumpeting Gnarr", false);
        // Commander is the MERGING object — it becomes an absorbed component
        // routed through put_component_into_zone on leave.
        let cmd_id = make_creature(&mut state, PlayerId(0), "Surrak Dragonclaw", true);

        let mut events = Vec::new();
        crate::game::merge::merge_object_onto(
            &mut state,
            cmd_id,  // merging object → absorbed component
            host_id, // target → survivor (keeps host_id as ObjectId)
            crate::game::merge::MergeSide::Top,
            &mut events,
        );
        assert!(
            state.objects[&host_id].merged_components.contains(&cmd_id),
            "commander (cmd_id) is an absorbed component of the merged pile"
        );

        // Bounce to hand: host_id (survivor) → hand via move_to_zone;
        // cmd_id (absorbed commander) → hand via put_component_into_zone.
        crate::game::zones::move_to_zone(&mut state, host_id, Zone::Hand, &mut events);

        // put_component_into_zone must preserve is_commander through
        // apply_zone_exit_cleanup / snapshot_for_zone_change.
        assert!(
            state.objects[&cmd_id].is_commander,
            "is_commander must survive put_component_into_zone"
        );
        assert_eq!(state.objects[&cmd_id].zone, Zone::Hand);

        // CR 903.9a must not turn this hand arrival into an SBA choice.
        check_state_based_actions(&mut state, &mut events);

        assert!(
            !matches!(
                state.waiting_for,
                WaitingFor::CommanderZoneChoice {
                    commander_id,
                    current_zone: Zone::Hand,
                    ..
                } if commander_id == cmd_id
            ),
            "CR 903.9a must not approximate a hand return; got {:?}",
            state.waiting_for
        );
    }
}
