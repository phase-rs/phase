use crate::types::game_state::RandomDraw;
use rand::Rng;

use crate::game::game_object::LinkedColor;
use crate::game::players;
use crate::types::ability::{
    ChoiceType, ChoiceValue, ChosenAttribute, ChosenSubtypeKind, ControllerRef, Effect,
    EffectError, EffectKind, PlayerChoiceDistinctness, PlayerRelation, ResolvedAbility,
    SeatDirection, TargetSelectionMode,
};
use crate::types::events::GameEvent;
use crate::types::game_state::{
    GameState, NamedChoiceSource, NamedChoiceSourceBinding, PendingContinuation,
    TriggerSourceContext, WaitingFor,
};
use crate::types::identifiers::ObjectId;
use crate::types::mana::ManaColor;
use crate::types::player::PlayerId;

/// Rank printed creature types in the chooser's registered game deck, per copy.
/// Live objects deliberately do not participate: control, copying, face-down
/// status, transformations and tokens cannot alter the registered card faces.
pub fn suggested_creature_types(
    state: &GameState,
    player: PlayerId,
    legal_options: &[String],
) -> Vec<String> {
    use std::collections::{BTreeMap, BTreeSet};

    let Some(pool) = state.deck_pools.iter().find(|pool| pool.player == player) else {
        return Vec::new();
    };
    let legal: BTreeSet<&str> = legal_options.iter().map(String::as_str).collect();
    let mut counts: BTreeMap<&str, u64> = BTreeMap::new();
    // CR 702.139a: revealing a companion moves it out of the pool onto the
    // player record, so read the revealed card there; an unrevealed one is
    // still in `current_companion`.
    let revealed_companion = state
        .players
        .iter()
        .find(|candidate| candidate.id == player)
        .and_then(|candidate| candidate.companion.as_ref())
        .map(|companion| &companion.card);
    let deck = pool
        .current_main
        .iter()
        .chain(pool.current_commander.iter())
        .chain(pool.current_companion.iter())
        .chain(revealed_companion)
        .chain(pool.current_signature_spell.iter())
        .map(|entry| (&entry.card, entry.count));
    let brought_in = state
        .outside_game_cards_brought_in
        .iter()
        .filter(|used| used.player == player)
        .filter_map(|used| {
            pool.current_sideboard
                .get(used.sideboard_index)
                .map(|entry| (&entry.card, used.count))
        });
    for (card, count) in deck.chain(brought_in) {
        // CR 205.3m: creatures and kindreds share creature subtypes. Read the
        // printed list, without expanding the Changeling ability.
        if !card.card_type.core_types.iter().any(|kind| {
            matches!(
                kind,
                crate::types::card_type::CoreType::Creature
                    | crate::types::card_type::CoreType::Kindred
                    | crate::types::card_type::CoreType::Tribal
            )
        }) {
            continue;
        }
        let printed: BTreeSet<&str> = card.card_type.subtypes.iter().map(String::as_str).collect();
        for subtype in printed.intersection(&legal) {
            *counts.entry(subtype).or_default() += u64::from(count);
        }
    }
    let mut ranked: Vec<_> = counts.into_iter().filter(|(_, count)| *count > 0).collect();
    ranked.sort_by(|(a, ac), (b, bc)| bc.cmp(ac).then_with(|| a.cmp(b)));
    ranked
        .into_iter()
        .map(|(name, _)| name.to_string())
        .collect()
}

/// Choose: present the player with a named set of options (creature type, color, etc.).
/// CR 700.2: Modal and choice-based spells/abilities require the controller to choose
/// from available options as part of casting or resolution.
/// Sets WaitingFor::NamedChoice so the player can select one.
/// The engine processes the ChooseOption response in engine.rs,
/// storing the result in GameState::last_named_choice for continuations.
pub fn resolve(
    state: &mut GameState,
    ability: &ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> Result<(), EffectError> {
    // NOTE: a random `Effect::Choose` (`selection: Random`) is resolved upstream
    // in `resolve_ability_chain` via `resolve_random_in_chain` and never reaches
    // this interactive resolver, so `selection` is intentionally ignored here.
    let (choice_type, persist, chooser_ref) = match &ability.effect {
        Effect::Choose {
            choice_type,
            persist,
            chooser,
            ..
        } => (choice_type.clone(), *persist, chooser.clone()),
        _ => {
            return Err(EffectError::InvalidParam(
                "expected Choose effect".to_string(),
            ))
        }
    };

    // CR 608.2d + CR 109.4: resolve WHO chooses. `You` (the default) is the
    // ability controller — the historic behavior. A targeted chooser
    // (`TargetPlayer` / `TargetOpponent`) reads the announced target via the
    // shared `controller_ref_player` authority (same read as the filter twin).
    let Some(designated) = crate::game::filter::controller_ref_player(
        state,
        ability.source_id,
        Some(ability.controller),
        Some(ability),
        &chooser_ref,
    ) else {
        // CR 609.3: no eligible chooser (e.g. the targeted player left the
        // game) — the choice does nothing, mirroring the empty-options path
        // below and `OpponentGuess`'s missing-guesser no-op. No label is
        // bound, so `ChosenLabelIs` gates downstream read an empty
        // resolution slot and neither branch fires (fail-closed at
        // resolution).
        state.cost_payment_failed_flag = true;
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    };

    // CR 801.5c (C2): a designated chooser outside the controller's range
    // cannot make the choice — the closest appropriate player to the
    // controller's left makes it instead (no prompt for the substitution).
    // Opponent-flavored designations keep the opponent relation (team-aware);
    // every other designation walks the living ring. A controller-designation
    // never reaches the fallback (CR 801.2b: the controller is always in
    // their own range), so no special case is needed. Fallback `None` (no
    // living appropriate seat at all) keeps the no-eligible-chooser no-op
    // above — the same fail-closed shape.
    let range_snap = crate::game::range::snapshot_for_source(state, ability.source_id);
    let choosing_player = if range_snap.is_some()
        && !crate::game::range::player_in_range_opt(range_snap, ability.controller, designated)
    {
        let relation = if matches!(
            chooser_ref,
            ControllerRef::Opponent | ControllerRef::TargetOpponent
        ) {
            PlayerRelation::Opponent
        } else {
            PlayerRelation::All
        };
        match players::closest_chooser_left(state, ability.controller, relation) {
            Some(fallback) => fallback,
            None => {
                state.cost_payment_failed_flag = true;
                events.push(GameEvent::EffectResolved {
                    kind: EffectKind::from(&ability.effect),
                    source_id: ability.source_id,
                    subject: None,
                });
                return Ok(());
            }
        }
    } else {
        designated
    };

    let options = compute_options(
        state,
        &choice_type,
        choosing_player,
        ability.controller,
        ability.source_id,
        ability.trigger_source.as_ref(),
        ability.source_incarnation,
        &ability.context.prior_player_choices,
    );

    // CR 609.3: If an effect attempts to do something impossible, it does only
    // as much as possible. When the engine enumerates the legal options for a
    // choice and the list is empty (e.g. "choose a player" once every eligible
    // player has already been chosen earlier in this resolution, or a "choose
    // an ability the target has" with no abilities to remove), there is nothing
    // to choose. The choice does nothing; the chain driver then skips any
    // continuation that depends on the missing chosen value while allowing
    // independent siblings to proceed. Emitting a `WaitingFor::NamedChoice`
    // with no options would wedge the game (issue #3040): the legal-action
    // enumerator yields no `ChooseOption`, so no player can advance the
    // decision. `CardName` / `Word` / `Artist` are excluded because their value
    // is player-supplied, so an empty engine list there is expected, not
    // impossible (only `CardName` has a wired free-text supply path today;
    // `Word` / `Artist` are a separate known frontend gap — see
    // `options_supplied_by_player`).
    if !named_choice_is_possible(&choice_type, &options) {
        // CR 801.5c (C14): guesser-designation fallback. Both "an opponent
        // guesses" producers wrap the guess in `Choose{Opponent}` + sub
        // `OpponentGuess{ChosenPlayer{0}}`; when range gates the designate set
        // to empty, the guesser designation — not the choice — falls back to
        // the closest opponent left of the controller. Fire conditions, in
        // this order (sub-shape FIRST): (d) the immediate sub is an
        // unconditioned `OpponentGuess` with guesser `ChosenPlayer{0}`; (a) a
        // range snapshot is active; (b) this choice designates an opponent;
        // (c) the chooser is the controller (C2-designated variants keep the
        // existing path). Anything else — including a conditioned Guess or a
        // non-guess Choose-Opponent — falls through to the 609.3 no-op below.
        let guess_sub = ability.sub_ability.as_deref().filter(|sub| {
            sub.condition.is_none()
                && matches!(
                    &sub.effect,
                    Effect::OpponentGuess {
                        guesser: ControllerRef::ChosenPlayer { index: 0 },
                        ..
                    }
                )
        });
        if let Some(sub) = guess_sub {
            if crate::game::range::snapshot_for_source(state, ability.source_id).is_some()
                && matches!(choice_type, ChoiceType::Opponent { .. })
                && choosing_player == ability.controller
            {
                if let Some(fallback) = players::closest_chooser_left(
                    state,
                    ability.controller,
                    PlayerRelation::Opponent,
                ) {
                    // Silent park + record: mirror the driver pause path
                    // (`effects/mod.rs` `progress.is_pending()` arm) line-for-line
                    // — clone, propagate targets, apply (empty parent) context —
                    // then park the stamped Guess so the driver skips the sub
                    // advance (`continuation_installed_by_this_effect`) and the
                    // Guess re-drains from the parked frame. Do NOT pre-stamp the
                    // seat (CORR-1): the single record below is the only write.
                    let mut sub_clone = sub.clone();
                    if super::should_propagate_parent_targets(ability, &sub_clone) {
                        sub_clone.replace_target_occurrences(super::inherited_parent_occurrences(
                            ability, sub,
                        ));
                    }
                    super::apply_parent_chain_context(&mut sub_clone, ability, None, state);
                    state.park_ability_continuation(PendingContinuation::new(
                        Box::new(sub_clone),
                        state,
                    ));
                    // Replicate the answer path's slot write (`bind_named_choice`):
                    // the prompt path holds `Player(pid)` during the Guess drain,
                    // so the fallback path must hold it too (F1/CORR-3).
                    state.last_named_choice = Some(ChoiceValue::Player(fallback));
                    // The LITERAL same write fn the `NamedChoice` answer handler
                    // uses, with literally identical args (parser `persist: false`
                    // + Opponent needs-context false ⇒ source `None`).
                    crate::game::engine_resolution_choices::record_own_player_choice(
                        state, None, fallback,
                    );
                    events.push(GameEvent::EffectResolved {
                        kind: EffectKind::from(&ability.effect),
                        source_id: ability.source_id,
                        subject: None,
                    });
                    return Ok(());
                }
            }
        }
        state.cost_payment_failed_flag = true;
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return Ok(());
    }

    let (source, persist_player) = named_choice_authority(state, ability, persist, &choice_type);
    register_exact_named_choice_source(state, source.as_ref());

    let prior_quality_choices = if ability.context.table_quality_choice_seat.is_some() {
        state
            .players
            .iter()
            .filter_map(|player| {
                let answer = player.chosen_attributes.iter().find_map(|attribute| {
                    match (&choice_type, attribute) {
                        (ChoiceType::Color { .. }, ChosenAttribute::Color(color)) => {
                            Some(color_name(*color).to_string())
                        }
                        (ChoiceType::CreatureType { .. }, ChosenAttribute::CreatureType(name)) => {
                            Some(name.clone())
                        }
                        // NOTE: no Sector arm — a sector choice is not a
                        // table-quality choice, so no prior answer echoes here.
                        _ => None,
                    }
                })?;
                Some((player.id, answer))
            })
            .collect()
    } else {
        Vec::new()
    };
    state.set_waiting_for(WaitingFor::NamedChoice {
        purpose: None,
        prior_quality_choices,
        substituted_quality: None,
        decision_subject_id: None,
        player: choosing_player,
        // CR 107.1a/b: publish the free-entry contract alongside the choice it
        // belongs to, so a client never has to re-derive it from `choice_type`.
        free_entry: choice_type.free_entry(),
        choice_type,
        options,
        source,
        // CR 607.2d / CR 607.2m (by analogy): `persist_player` is an INDEPENDENT
        // routing discriminator, not a repurposing of source authority. During a
        // `player_scope: All` fan-out (effects/mod.rs `set_scoped_player_recursive`),
        // `ability.scoped_player` names the fanned per-player value, so a
        // persisting choice records the anchor onto that exact player. Outside a
        // fan-out (Khans Siege), `scoped_player` is `None`, so this stays `None`
        // and the exact-object source binding is preserved unchanged.
        persist_player,
    });
    // CR 800.4g: a queued seat can leave before its choice comes due.
    if ability.context.table_quality_choice_seat.is_some() {
        crate::game::elimination::reconcile_table_quality_choice(state);
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });

    Ok(())
}

/// CR 608.2d (override) + CR 701.9b (analogous) + CR 109.4: Resolve a random
/// `Effect::Choose` in place, mutating `ability` so the chain's downstream
/// sub-ability propagation (`apply_parent_chain_context`) and any
/// `ControllerRef::ChosenPlayer`-scoped sub (Strax's "When you do, ~ fights
/// another target creature that player controls") see the game-selected value —
/// the controller does NOT choose. Mirrors `random_select_targets_for_ability`
/// for targets: the pick happens at the resolution point with a mutable
/// ability, so no interactive `WaitingFor::NamedChoice` is ever raised.
///
/// Returns `true` when the choice was resolved (random + a value was picked, or
/// random + impossible/empty so the effect did nothing per CR 609.3). Returns
/// `false` for a non-random `Effect::Choose`, leaving it to the interactive
/// `resolve` path. Emits the `EffectResolved` event itself when it resolves.
pub(crate) fn resolve_random_in_chain(
    state: &mut GameState,
    ability: &mut ResolvedAbility,
    events: &mut Vec<GameEvent>,
) -> bool {
    let (choice_type, persist) = match &ability.effect {
        Effect::Choose {
            choice_type,
            persist,
            selection: TargetSelectionMode::Random,
            // Random: the game picks uniformly — no player is prompted, so the
            // chooser is irrelevant here (mirrors the interactive path below,
            // which resolves it).
            chooser: _,
        } => (choice_type.clone(), *persist),
        _ => return false,
    };

    let options = compute_options(
        state,
        &choice_type,
        ability.controller,
        ability.controller,
        ability.source_id,
        ability.trigger_source.as_ref(),
        ability.source_incarnation,
        &ability.context.prior_player_choices,
    );

    // CR 609.3: An impossible random choice (no legal option) does nothing; the
    // chain then skips any continuation that depends on the missing value while
    // independent siblings proceed — mirrors the interactive empty-options path.
    if options.is_empty() && !choice_type.options_supplied_by_player() {
        state.cost_payment_failed_flag = true;
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return true;
    }
    if options.is_empty() {
        events.push(GameEvent::EffectResolved {
            kind: EffectKind::from(&ability.effect),
            source_id: ability.source_id,
            subject: None,
        });
        return true;
    }

    // CR 608.2d (override): the game selects uniformly at random.
    let index = state
        .rng
        .draw(RandomDraw::Outcome)
        .random_range(0..options.len());
    let chosen = options[index].clone();

    let (mut source, persist_player) =
        named_choice_authority(state, ability, persist, &choice_type);
    register_exact_named_choice_source(state, source.as_ref());
    if let Some(context) = bind_named_choice(
        state,
        &choice_type,
        &chosen,
        source.as_mut(),
        persist_player,
        Some(ability),
    ) {
        if matches!(choice_type, ChoiceType::CardName { .. }) {
            ability.update_trigger_source_context_through_chain(context);
        } else {
            ability.update_trigger_source_context_in_resolution_segment(context);
        }
    }
    // CR 101.4 + CR 608.2d: mirror the interactive answer handler so a
    // game-selected number is readable per-player too (CR 608.2d override — the
    // game makes the choice, but it is still THIS player's chosen number).
    record_player_chosen_number(state, ability.controller, &choice_type, &chosen);
    if let Some(seat) = persist_player {
        record_player_quality_choice(state, seat, &choice_type, &chosen);
    }

    // CR 608.2c + CR 109.4: A `Choose(Player)`/`Choose(Opponent)` answer binds a
    // resolution-scoped chosen player. Append it to the resolving ability's
    // `chosen_players` so the dependent sub (`ControllerRef::ChosenPlayer`) and
    // any later `Choose(Player)` in this resolution see it; the chain propagates
    // it to the sub via `apply_parent_chain_context`.
    if choice_type.chooses_player() {
        if let Ok(pid) = chosen.parse::<u8>() {
            let mut updated = ability.chosen_players.clone();
            updated.push(PlayerId(pid));
            ability.set_chosen_players_recursive(&updated);
            // CR 608.2c + CR 608.2d: the game-selected answer is this
            // ability's own choice (the random site mutates the resolving
            // ability itself), so it joins the reference set a later
            // "different"/ordinal choice excludes and, when it settles a
            // bound per-object member, the ability's assignment.
            ability.record_prior_player_choice(PlayerId(pid));
        }
    }

    events.push(GameEvent::EffectResolved {
        kind: EffectKind::from(&ability.effect),
        source_id: ability.source_id,
        subject: None,
    });
    true
}

/// CR 607.2d + CR 707.6: record the color answered for an object that is still
/// entering, with the ability set that asked. A permanent that has entered keeps
/// its record: a later choice answers another ability.
fn record_linked_entry_color(state: &mut GameState, id: ObjectId, color: ManaColor) {
    // A token entering as a copy (an embalmed Vizier of Many Faces) is asked
    // while its entry is held only by `pending_token_battlefield_entry`.
    let entering = crate::game::engine_replacement::entrant_has_not_entered(state, id)
        || state
            .pending_token_battlefield_entry
            .as_ref()
            .is_some_and(|pending| pending.object_id == id);
    if !entering {
        return;
    }
    let Some(set) = state
        .entering_or_live_object(id)
        .map(|object| object.characteristic_set())
    else {
        return;
    };
    if let Some(record) = state.linked_color_mut(id) {
        *record = LinkedColor::Chosen { color, set };
    }
}

/// CR 607.2d + CR 613.1 + CR 109.4: Bind a resolved named choice into game
/// state. Single authority shared by the interactive `ChooseOption` answer
/// handler and the random `Effect::Choose` resolver so the persist-attribute,
/// layer-recompute, and `last_named_choice` paths stay byte-identical.
///
/// Faithfully reproduces the state-side binding the interactive handler
/// performs (`engine_resolution_choices.rs`): an exact-object source binding
/// permits a persistable choice to be pushed onto that source's
/// `chosen_attributes` and (for the layer-affecting choice kinds) layers are
/// recomputed. Resolution-scoped
/// land/nonland choices intentionally keep only `last_named_choice` so the
/// chosen kind or guess can drive the current resolution without rendering a
/// lasting source-card badge. The resolution-scoped `chosen_players` append for
/// `Player`/`Opponent` choices is the CALLER's responsibility because its
/// destination differs (the interactive path appends to the stashed
/// continuation chain; the random path mutates the resolving ability directly).
///
/// CR 607.2d / CR 607.2m (by analogy): when `persist_player` is `Some(pid)`, the
/// answer is a PER-PLAYER anchor label — it is pushed onto
/// `state.players[pid].chosen_attributes` ONLY and the object-push branch is
/// SKIPPED entirely, so no `Label` lands on an exact-object source (an
/// object-scoped `ChosenLabelIs` must never read a per-player anchor). The two
/// destinations are mutually exclusive.
pub(crate) fn bind_named_choice(
    state: &mut GameState,
    choice_type: &ChoiceType,
    choice: &str,
    mut source: Option<&mut NamedChoiceSource>,
    persist_player: Option<PlayerId>,
    inline_chooser: Option<&mut ResolvedAbility>,
) -> Option<TriggerSourceContext> {
    let answer = ChoiceValue::from_choice(choice_type, choice);
    // CR 608.2c + CR 608.2d: Apply the answer to the marked next instruction
    // whether that instruction is still inline or parked for a player answer.
    let instruction_card_type = match &answer {
        Some(ChoiceValue::CardType(card_type)) => Some(*card_type),
        _ => None,
    };
    if let Some(card_type) = instruction_card_type {
        let consumer = match inline_chooser {
            Some(chooser) => chooser.sub_ability.as_deref_mut(),
            None => state
                .active_ability_continuation_frame_mut()
                .map(|frame| frame.pending.chain.as_mut())
                .filter(|holder| named_choice_answer_owned_by(source.as_deref(), holder)),
        };
        if let Some(binding) = consumer.and_then(|consumer| consumer.instruction_card_type.as_mut())
        {
            binding.answer = Some(card_type);
        }
    }
    // CR 608.2c + CR 122.1: `PutChosenCounter` consumes this explicit
    // resolution-local result, rather than re-reading an object or LKI source.
    // The counter-kind resolver clears it before every instruction, including
    // an impossible zero-kind choice; this write therefore covers identical
    // interactive and auto-selected answer paths.
    if matches!(choice_type, ChoiceType::CounterKind { .. }) {
        state.chosen_counter_kind_this_resolution = ChoiceValue::from_choice(choice_type, choice)
            .and_then(|value| match value {
                ChoiceValue::Counter(kind) => Some(kind),
                _ => None,
            });
    }
    // CR 105.4 + CR 608.2c: "that color" later in this resolution names this
    // answer, whether or not the chooser persists it and whatever other kind
    // of choice comes between (`named_color_this_resolution`).
    if let Some(ChoiceValue::Color(color)) = &answer {
        state.named_color_this_resolution = Some(*color);
    }
    // CR 607.2d + CR 608.2c: "that label" later in this resolution names this
    // answer, whether or not the chooser persists it (self-or-others scheme
    // branch gates). Gated on the LABELED choice type — a Word/Artist answer
    // also decodes to `ChoiceValue::Label` but names no anchor word.
    if matches!(choice_type, ChoiceType::Labeled { .. }) {
        state.named_label_this_resolution = Some(choice.to_string());
    }
    // CR 201.4 + CR 608.2c: "the card with the chosen name" later in this
    // resolution names this answer, whether or not the source is still there
    // to persist it.
    if matches!(choice_type, ChoiceType::CardName { .. }) {
        state.named_card_name_this_resolution = Some(choice.to_string());
    }
    let updated_context = source.as_deref_mut().and_then(|source| {
        let context = source.context.as_deref_mut()?;
        if !choice_type.is_resolution_scoped_card_predicate_choice() {
            // CR 608.2d + CR 201.2a: the resolution context answers "the name
            // announced while applying THIS effect", so a fresh naming replaces
            // the snapshot's earlier answers (a recast spell's prior casts).
            // The source object's own history is untouched (CR 607.2d readers).
            if matches!(choice_type, ChoiceType::CardName { .. }) {
                context
                    .lki
                    .chosen_attributes
                    .retain(|attribute| !matches!(attribute, ChosenAttribute::CardName(_)));
            }
            apply_choice_attributes(&mut context.lki.chosen_attributes, choice_type, choice);
        }
        Some(context.clone())
    });
    let exact_object_source = source
        .as_deref()
        .filter(|source| source.is_exact_object_and_resolution())
        .cloned();
    // NOTE: no sector twin — no persist-channel consumer reads sectors;
    // grant-latching reads color only (effect.rs Protection/HexproofFrom arms).
    let persisting_color_answer =
        exact_object_source.is_some() && matches!(choice_type, ChoiceType::Color { .. });
    if let Some(pid) = persist_player.filter(|_| matches!(choice_type, ChoiceType::Labeled { .. }))
    {
        // CR 607.2d / CR 607.2m (by analogy): per-player anchor. Unlike an
        // object's `chosen_attributes` (which accumulates a history — The
        // Toymaker's Trap reads every number it has committed), a PLAYER anchor
        // answers "what did this player choose", so re-choosing REPLACES the
        // prior answer of the same kind. Replace-on-rechoose is keyed on the
        // attribute's own discriminant, which is byte-identical to the previous
        // `Label`-only retain for the one kind routed here today and keeps any
        // other kind a different effect recorded on the player untouched.
        if let Some(attr) = ChosenAttribute::from_choice(choice_type.clone(), choice) {
            if let Some(player) = state.players.iter_mut().find(|p| p.id == pid) {
                let replaced = std::mem::discriminant(&attr);
                player
                    .chosen_attributes
                    .retain(|a| std::mem::discriminant(a) != replaced);
                player.chosen_attributes.push(attr);
            }
            // CR 613.1: per-player labels feed statics/filters — re-run layers.
            crate::game::layers::mark_layers_full(state);
        }
        state.last_named_choice = answer;
        return updated_context;
    }
    if let Some(source) = exact_object_source {
        // CR 608.2d: A multi-keyword choice (`ChoiceType::Keyword { count > 1 }`,
        // e.g. Greymond's "choose two abilities from among ...") arrives as one
        // comma-joined answer ("First Strike, Vigilance"). Split it on ',' and
        // trim each token (tolerating "A, B" / "A,B" / "A ,B" whitespace
        // variants) and persist one `ChosenAttribute::Keyword` per token so each
        // chosen ability is independently readable by the `AddChosenKeyword`
        // plural grant. The single-keyword path (count == 1, and every other
        // choice type) produces a single attribute, byte-identical to before.
        if let Some(chosen_attributes) = source.source_mut_exact_for_resolution(state) {
            let attrs = chosen_attributes_for_choice(choice_type, choice);
            if !attrs.is_empty() {
                // CR 608.2d: A keyword choice represents the CURRENT answer set,
                // not an accumulation. A source that makes a fresh keyword choice
                // each time its effect resolves (Angelic Skirmisher — "At the
                // beginning of combat on your turn, choose first strike, vigilance,
                // or lifelink. Creatures you control gain that ability until end of
                // turn") must REPLACE its prior keyword answer, otherwise the
                // `AddChosenKeyword` plural read would grant every historical
                // choice. Clear only `ChosenAttribute::Keyword` (Greymond's single
                // as-enters bind clears nothing, so its behavior is unchanged).
                // `Color` ACCUMULATES in `apply_choice_attributes` rather than
                // replacing (CR 607.2d + CR 608.2d): `GameObject::chosen_color()`,
                // `choose::resolution_chosen_color()` and
                // `GameObject::current_chosen_color()` each read a different end
                // of that list. Every remaining chosen-attribute kind (Subtype,
                // CardName, Label, …) is untouched so RemoveChosenKeyword/Urborg
                // and the anchor-word/Morophon cards keep accumulating per their
                // own rules.
                apply_choice_attributes(chosen_attributes, choice_type, choice);
                if let Some(ChoiceValue::Color(color)) = &answer {
                    record_linked_entry_color(
                        state,
                        source.prompt.identity.reference.object_id,
                        *color,
                    );
                }
                // CR 607.2d + CR 613.1: Persisted ETB/modal choices (card name,
                // creature type, card type, color, etc.) can gate
                // source-dependent continuous or rule effects. Layer evaluation
                // may have run before the choice was made — re-run.
                // NOTE: no Sector arm — a sector choice gates no static, so
                // layers never re-run for it.
                if matches!(
                    choice_type,
                    ChoiceType::CardName { .. }
                        | ChoiceType::CreatureType { .. }
                        | ChoiceType::CardType { .. }
                        | ChoiceType::BasicLandType
                        | ChoiceType::Color { .. }
                        | ChoiceType::Keyword { .. }
                        | ChoiceType::Player { .. }
                        | ChoiceType::Opponent { .. }
                        // CR 613.1: A persisted `Label` gates `ChosenLabelIs`
                        // continuous statics — anchor-word modal permanents
                        // (Khans Sieges) and the modal as-enters P/T class
                        // (Primal Plasma/Clay, Corrupted Shapeshifter, Aquamorph
                        // Entity), whose Layer-7b SetPower/SetToughness apply only
                        // while the chosen label is active. Without re-running
                        // layers here the pre-choice printed P/T survives (a modal
                        // creature that entered printed 0/0 would then die to SBAs
                        // before its gated static could set its real P/T).
                        | ChoiceType::Labeled { .. }
                ) {
                    crate::game::layers::mark_layers_full(state);
                }
            }
        }
    }

    state.last_named_choice = answer;
    updated_context
}

/// CR 608.2d then CR 607.2d, in that order: the colour an effect created by
/// THIS resolution must use.
///
/// `named_color_this_resolution` answers "what did the effect being applied
/// announce", whether or not the chooser persists it (Brave the Elements,
/// Mother of Runes). The fallback answers "what did this object's linked
/// supplier choose": a grant whose own resolution announced no colour (Floating
/// Shield's sacrifice ability) reads the linked answer and is therefore immune
/// to any later independent choice on the same object.
pub(crate) fn resolution_chosen_color(
    state: &GameState,
    source_id: crate::types::identifiers::ObjectId,
) -> Option<ManaColor> {
    state
        .named_color_this_resolution
        .or_else(|| state.objects.get(&source_id)?.chosen_color())
}

/// CR 608.2d then CR 607.2d, in that order: the subtype (creature type or basic
/// land type, per `kind`) a type change created by THIS resolution must use.
///
/// The resolution slot answers "what did the effect being applied announce"; the
/// fallback answers "what did this object's linked supplier choose". The
/// "becomes the creature type / basic land type of your choice" choosers are
/// `persist: false`, so their answer never reaches the source's
/// `chosen_attributes` — it lives only in `state.last_named_choice`, which stays
/// set while the chooser's continuation (the type-changing `GenericEffect`)
/// drains. A grant whose own chain announced no subtype falls through to the
/// source's linked answer.
pub(crate) fn resolution_chosen_subtype(
    state: &GameState,
    source_id: crate::types::identifiers::ObjectId,
    kind: &ChosenSubtypeKind,
) -> Option<String> {
    match kind {
        ChosenSubtypeKind::CreatureType => match &state.last_named_choice {
            Some(ChoiceValue::CreatureType(creature_type)) => Some(creature_type.clone()),
            _ => state.objects.get(&source_id)?.chosen_subtype_str(kind),
        },
        // `resolution_chosen_basic_land_type` already falls back to the source's
        // linked answer, so no second fallback here.
        ChosenSubtypeKind::BasicLandType => {
            let land_type = resolution_chosen_basic_land_type(state, source_id)?;
            Some(land_type.as_subtype_str().to_string())
        }
    }
}

/// CR 608.2d then CR 607.2d, in that order: the basic land type a land-type
/// change created by THIS resolution must use — this resolution's
/// `persist: false` answer in `state.last_named_choice`, else the source's linked
/// `ChosenAttribute::BasicLandType`.
pub(crate) fn resolution_chosen_basic_land_type(
    state: &GameState,
    source_id: crate::types::identifiers::ObjectId,
) -> Option<crate::types::ability::BasicLandType> {
    match &state.last_named_choice {
        Some(ChoiceValue::BasicLandType(land_type)) => Some(*land_type),
        _ => state.objects.get(&source_id)?.chosen_basic_land_type(),
    }
}

/// CR 608.2h: the seating direction an effect created by THIS resolution must
/// use. It is this resolution's labeled answer, which is recorded whether or not
/// the source is still there to persist it.
pub(crate) fn resolution_chosen_direction(state: &GameState) -> Option<SeatDirection> {
    state
        .named_label_this_resolution
        .as_deref()
        .and_then(SeatDirection::from_choice_label)
}

/// CR 608.2d + CR 614.12a + CR 607.2d: whether an answered player choice is
/// the holder's own instruction choice. A prompt bound to another object — an
/// "As ~ enters, choose a player" replacement of a permanent entering while
/// the holder resolves — is that object's linked choice, not the resolving
/// ability's: it neither binds the holder's chosen-player anaphor nor joins
/// its reference set. A source-less prompt was raised by the holder's own
/// resolution-only choice.
pub(crate) fn named_choice_answer_owned_by(
    source: Option<&NamedChoiceSource>,
    holder: &ResolvedAbility,
) -> bool {
    source.is_none_or(|source| source.prompt.identity.reference.object_id == holder.source_id)
}

/// CR 608.2c + CR 608.2d: the frame holding a resolving ability's pending
/// player answer — the active frame, when it is that ability's parked
/// continuation or its parked repeat template. The repeat driver binds a
/// per-object member here and the answer site records here, through this one
/// selection, so a member is bound on exactly the frame its answer reaches.
pub(crate) enum PlayerChoiceHolder<'a> {
    Continuation(&'a mut ResolvedAbility),
    RepeatTemplate(&'a mut ResolvedAbility),
}

impl PlayerChoiceHolder<'_> {
    /// The held ability, whichever frame kind holds it.
    pub(crate) fn ability_mut(&mut self) -> &mut ResolvedAbility {
        match self {
            PlayerChoiceHolder::Continuation(ability)
            | PlayerChoiceHolder::RepeatTemplate(ability) => ability,
        }
    }
}

/// Selects the [`PlayerChoiceHolder`] whose ability `owns` accepts. Both frame
/// accessors read the stack top only, so at most one arm can match and a
/// frame below the top is never selected.
pub(crate) fn player_choice_holder_mut(
    state: &mut GameState,
    owns: impl Fn(&ResolvedAbility) -> bool,
) -> Option<PlayerChoiceHolder<'_>> {
    if state
        .active_ability_continuation_frame()
        .is_some_and(|frame| owns(&frame.pending.chain))
    {
        return state
            .active_ability_continuation_frame_mut()
            .map(|frame| PlayerChoiceHolder::Continuation(frame.pending.chain.as_mut()));
    }
    if state
        .active_repeat_for()
        .is_some_and(|repeat| owns(&repeat.ability))
    {
        return state
            .active_repeat_for_mut()
            .map(|repeat| PlayerChoiceHolder::RepeatTemplate(repeat.ability.as_mut()));
    }
    None
}

pub(crate) fn named_choice_authority(
    state: &GameState,
    ability: &ResolvedAbility,
    persist: bool,
    choice_type: &ChoiceType,
) -> (Option<NamedChoiceSource>, Option<PlayerId>) {
    // CR 607.2d / CR 607.2m (by analogy): a persisting `Labeled` answer chosen
    // during a per-player iteration is the planar anchor (Two Streams Facility),
    // recorded on the choosing player instead of the source object.
    //
    // NOTE for future axes: `scoped_player` is NOT a reliable "this is a
    // per-player fan-out" marker — it is also set for a plain triggered ability
    // resolving for its own controller (measured: The Toymaker's Trap's upkeep
    // trigger arrives here with `scoped_player == controller == Some(P0)`,
    // indistinguishable from the first iteration of a real fan-out). Adding a
    // choice kind to this routing therefore MOVES the answer off the source for
    // single-chooser cards too, which breaks any object-scoped reader. The
    // per-player secret number (CR 101.4) is instead recorded ADDITIVELY by
    // `record_player_chosen_number`, leaving every existing source binding
    // intact.
    let persist_player = (persist && matches!(choice_type, ChoiceType::Labeled { .. }))
        .then_some(ability.scoped_player)
        .flatten();
    let needs_context =
        choice_type.needs_choice_source_context() || (persist && persist_player.is_none());
    let persist_player = persist_player.or(ability.context.table_quality_choice_seat);
    if !needs_context {
        return (None, persist_player);
    }

    // CR 614.12a: a persisting as-enters choice ("As this ~ enters, choose a
    // colour"; Tribute's CR 702.104a opponent choice) resolves while its source is
    // a LIMINAL entrant — decided, but not yet in `state.objects`. Reading
    // `objects` alone yielded no context, so `NamedChoiceSource` came back `None`,
    // the prompt was raised unbound, and the answer persisted nowhere: every copy
    // token of such a permanent entered having forgotten its own entry choice.
    let context = ability.trigger_source.clone().or_else(|| {
        state
            .entering_or_live_object(ability.source_id)
            .map(|source| crate::game::triggers::trigger_source_context_for_latch(state, source))
    });
    let binding = if persist && persist_player.is_none() {
        NamedChoiceSourceBinding::ExactObjectAndResolution
    } else {
        NamedChoiceSourceBinding::ResolutionContext
    };
    (
        context.map(|context| NamedChoiceSource::from_trigger_source(context, binding)),
        persist_player,
    )
}

/// CR 101.4 + CR 608.2d: Record the number a PLAYER chose onto that player, as
/// the per-resolution ledger [`crate::types::ability::QuantityRef::PlayerChosenNumber`]
/// folds into "the highest / lowest number" (Wheel of Misfortune, Menacing Ogre,
/// Life at Stake).
///
/// ADDITIVE, not a reroute: the source-object binding that `bind_named_choice`
/// performs is left exactly as it was, so a single-chooser card whose reader is
/// object-scoped (The Toymaker's Trap's committed number, read through
/// `QuantityRef::ChosenNumber`) is unaffected. The two axes answer different
/// questions — "what number is committed on this permanent" versus "what number
/// did this player choose" — and a card may legitimately want either.
///
/// Recording it for EVERY number choice rather than only for a detected
/// per-player fan-out is deliberate: `ResolvedAbility::scoped_player` is set for
/// a plain triggered ability resolving for its own controller as well as for a
/// real fan-out iteration, so there is no reliable runtime marker to gate on.
/// The write is harmless where nothing reads it — the ledger is cleared at every
/// top-level resolution entry (`effects::resolve_ability_chain`, depth 0), and
/// `game::visibility` keeps a player's number private to that player, so an
/// unread copy can neither leak nor survive into a later resolution.
///
/// Replace-on-rechoose: a player holds exactly one chosen number, so a second
/// choice in the same resolution supersedes the first.
pub(crate) fn record_player_chosen_number(
    state: &mut GameState,
    chooser: PlayerId,
    choice_type: &ChoiceType,
    choice: &str,
) {
    if !matches!(choice_type, ChoiceType::NumberRange { .. }) {
        return;
    }
    let Ok(value) = choice.parse::<u32>() else {
        return;
    };
    if let Some(player) = state.players.iter_mut().find(|p| p.id == chooser) {
        player.replace_chosen_number(value, ChosenAttribute::Number);
    }
}

/// CR 805.6: order the outstanding quality decisions within one APNAP team.
pub(crate) fn table_quality_team_order_prompt(
    state: &GameState,
    team: &[PlayerId],
) -> Option<WaitingFor> {
    let &first = team.first().filter(|_| team.len() > 1)?;
    let mut prompt = crate::game::turns::team_order_prompt(state, first, team.iter().copied());
    if let WaitingFor::NamedChoice {
        player, purpose, ..
    } = &mut prompt
    {
        *purpose = Some(crate::types::game_state::NamedChoicePurpose::PerPlayerChoiceOrder);
        if !crate::game::players::is_alive(state, *player) {
            // CR 800.4g + CR 800.4h: the team's obligations survive departure.
            let entry = state.resolving_stack_entry.as_ref()?;
            *player = crate::game::players::substitute_chooser_election(state, entry).elector;
        }
    }
    Some(prompt)
}

pub(crate) fn awaits_table_quality_team_order(state: &GameState) -> bool {
    state
        .active_ability_continuation()
        .is_some_and(|pending| pending.chain.context.table_quality_choice_team.len() > 1)
}

/// CR 805.6: move the elected teammate's leg to the front, keeping the
/// remaining quality decisions and the following instruction in the queue.
pub(crate) fn choose_table_quality_team_order(state: &mut GameState, seat: PlayerId) -> Option<()> {
    let head = &mut state.active_ability_continuation_frame_mut()?.pending.chain;
    let team = &head.context.table_quality_choice_team;
    let index = team.iter().position(|&member| member == seat)?;
    if index == 0 {
        let next = head.sub_ability.as_mut()?;
        let mut remaining = std::mem::take(&mut head.context.table_quality_choice_team);
        remaining.remove(0);
        next.context.table_quality_choice_team = remaining;
    } else {
        let mut link = &mut head.sub_ability;
        for _ in 1..index {
            link = &mut link.as_mut()?.sub_ability;
        }
        let mut selected = link.take()?;
        *link = selected.sub_ability.take();
        head.context.table_quality_choice_team.remove(index);
        std::mem::swap(&mut selected.sub_link, &mut head.sub_link);
        std::mem::swap(head, &mut selected);
        head.sub_ability = Some(selected);
    }
    Some(())
}

pub(crate) fn per_player_quality_choice(ability: &ResolvedAbility) -> Option<&ChoiceType> {
    use crate::types::ability::{ChosenColorBy, ChosenCreatureTypeBy, FilterProp};

    let Effect::Choose { choice_type, .. } = &ability.effect else {
        return None;
    };
    let consumer = ability.sub_ability.as_deref()?;
    let target = crate::types::ability::mass_all_target_filter(&consumer.effect)?;
    // NOTE: no (Sector, IsChosenSector) pair — sector has no by-axis, so it
    // can never be a per-player quality shape.
    crate::types::ability::filter_contains_filter_prop(target, &|property| {
        matches!(
            (choice_type, property),
            (
                ChoiceType::Color { .. },
                FilterProp::IsChosenColor {
                    chosen_by: ChosenColorBy::ObjectController
                }
            ) | (
                ChoiceType::CreatureType { .. },
                FilterProp::IsChosenCreatureType {
                    chosen_by: ChosenCreatureTypeBy::AnyPlayer
                }
            )
        )
    })
    .then_some(choice_type)
}

pub(crate) fn clear_player_quality_choices(state: &mut GameState, choice: Option<&ChoiceType>) {
    for player in &mut state.players {
        player
            .chosen_attributes
            .retain(|attribute| match attribute {
                ChosenAttribute::Color(_) => {
                    choice.is_some_and(|kind| !matches!(kind, ChoiceType::Color { .. }))
                }
                ChosenAttribute::CreatureType(_) => {
                    choice.is_some_and(|kind| !matches!(kind, ChoiceType::CreatureType { .. }))
                }
                ChosenAttribute::BasicLandType(_)
                | ChosenAttribute::CardType(_)
                | ChosenAttribute::OddOrEven(_)
                | ChosenAttribute::CardName(_)
                | ChosenAttribute::Number(_)
                | ChosenAttribute::RevealedNumber(_)
                | ChosenAttribute::Player(_)
                | ChosenAttribute::TwoColors(_)
                | ChosenAttribute::TributeOutcome(_)
                | ChosenAttribute::Keyword(_)
                | ChosenAttribute::Label(_)
                | ChosenAttribute::Card(_)
                | ChosenAttribute::Counter(_)
                | ChosenAttribute::Direction(_)
                | ChosenAttribute::CopiableSnapshot(_)
                | ChosenAttribute::NotedManaSpent(_)
                // A sector choice is never per-player quality, so a
                // quality-clear always keeps it.
                | ChosenAttribute::Sector(_) => true,
            });
    }
}

/// CR 101.4b: Publish the validated answer on the seat's public projection.
pub(crate) fn record_player_quality_choice(
    state: &mut GameState,
    seat: PlayerId,
    choice_type: &ChoiceType,
    answer: &str,
) {
    // NOTE: no Sector arm — sector choices are never per-player quality.
    if !matches!(
        choice_type,
        ChoiceType::Color { .. } | ChoiceType::CreatureType { .. }
    ) {
        return;
    }
    if let Some(attribute) = ChosenAttribute::from_choice(choice_type.clone(), answer) {
        if let Some(player) = state.players.iter_mut().find(|p| p.id == seat) {
            player
                .chosen_attributes
                .retain(|old| std::mem::discriminant(old) != std::mem::discriminant(&attribute));
            player.chosen_attributes.push(attribute);
        }
    }
}

fn register_exact_named_choice_source(state: &mut GameState, source: Option<&NamedChoiceSource>) {
    let Some(source) = source.filter(|source| source.is_exact_object_and_resolution()) else {
        return;
    };
    let Some(context) = source.context.as_deref().cloned() else {
        return;
    };
    let Some(ability) = state
        .resolving_stack_entry
        .as_mut()
        .and_then(|entry| entry.ability_mut())
        .filter(|ability| ability.source_id == context.identity.reference.object_id)
    else {
        return;
    };
    ability.set_trigger_source_recursive(context);
}

pub(crate) fn chosen_attributes_for_choice(
    choice_type: &ChoiceType,
    choice: &str,
) -> Vec<ChosenAttribute> {
    match choice_type {
        ChoiceType::Keyword { options, count } if *count > 1 => choice
            .split(',')
            .filter_map(|token| {
                ChosenAttribute::from_choice(
                    ChoiceType::Keyword {
                        options: options.clone(),
                        count: 1,
                    },
                    token.trim(),
                )
            })
            .collect(),
        ChoiceType::Labeled { options }
            if options.len() == 2
                && options
                    .iter()
                    .all(|option| SeatDirection::from_choice_label(option).is_some())
                && options.iter().any(|option| {
                    SeatDirection::from_choice_label(option) == Some(SeatDirection::Left)
                })
                && options.iter().any(|option| {
                    SeatDirection::from_choice_label(option) == Some(SeatDirection::Right)
                }) =>
        {
            SeatDirection::from_choice_label(choice)
                .map(ChosenAttribute::Direction)
                .or_else(|| ChosenAttribute::from_choice(choice_type.clone(), choice))
                .into_iter()
                .collect()
        }
        _ => ChosenAttribute::from_choice(choice_type.clone(), choice)
            .into_iter()
            .collect(),
    }
}

fn apply_choice_attributes(
    destination: &mut Vec<ChosenAttribute>,
    choice_type: &ChoiceType,
    choice: &str,
) {
    let attrs = chosen_attributes_for_choice(choice_type, choice);
    if attrs.is_empty() {
        return;
    }
    if matches!(choice_type, ChoiceType::Keyword { .. }) {
        destination.retain(|attribute| !matches!(attribute, ChosenAttribute::Keyword(_)));
    }
    if matches!(choice_type, ChoiceType::CounterKind { .. }) {
        destination.retain(|attribute| !matches!(attribute, ChosenAttribute::Counter(_)));
    }
    // CR 607.2d + CR 608.2d + CR 400.7: A source's chosen colours now ACCUMULATE
    // rather than replace, because three distinct rules concepts read this list
    // and each is entitled to a different end of it:
    //
    //   - `GameObject::chosen_color()` — CR 607.2d, the LINKED read: "what did
    //     this object's supplier choose". Oldest-since-entry (first match).
    //   - `choose::resolution_chosen_color()` — CR 608.2d, "what did THIS
    //     resolution announce". Reads `state.named_color_this_resolution`,
    //     falling back to `chosen_color()` for a linked anaphoric reader whose
    //     own chooser was suppressed.
    //   - `GameObject::current_chosen_color()` — "the current answer". Newest
    //     (last match): `game/filter.rs`'s two `ChosenColorBy::Source` arms and
    //     `game/effects/prevent_damage.rs`'s prevention-shield read all want the
    //     most recent choice, not the historical one.
    //   - `GameObject::linked_color` — CR 607.2d, the answer given as the
    //     permanent entered. Not in this list: `ChosenColorBy::SourceLinked`
    //     reads it.
    //
    // CR 400.7 covers why the list can hold more than one entry at all: a spell
    // recast after returning from the graveyard (Wash Out via Regrowth,
    // Prismatic Strands via flashback) is a NEW object, and `chosen_attributes`
    // is cleared only by `reset_for_battlefield_entry` (game/game_object.rs),
    // which a spell never reaches — so a second `Choose a color.` on the same
    // permanent (Mother of Runes or Knight of Dawn re-activating) and a second
    // cast of the same spell both add a second entry rather than overwrite the
    // first.
    //
    // Deliberately Color-only: `Keyword` (the arm above) and `CounterKind` stay
    // current-only replace-on-rechoose because their only readers want the
    // current answer and gain nothing from a history; `CardName` / `CreatureType`
    // are LAST-match (`.rev()`) reads that already keep their history; and a
    // `NumberDistinctness::DistinctFromSourceHistory` number MUST accumulate so
    // prior picks stay illegal options (CR 608.2d). Color is the one kind with
    // three readers wanting three different ends of the same list, which is why
    // it alone gets the accumulate-and-split treatment. Follow-up F10 is closed
    // by this change — see `docs/parser-misparse-backlog.md`.
    if attrs
        .iter()
        .any(|attribute| matches!(attribute, ChosenAttribute::Direction(_)))
    {
        destination.retain(|attribute| !matches!(attribute, ChosenAttribute::Direction(_)));
    }
    destination.extend(attrs);
}

/// CR 608.2d + CR 400.7: the card names this choice's source has already
/// committed ("a card name that hasn't been chosen"), read from the source
/// incarnation the ability was made for — never from a later object that merely
/// shares its storage id. CR 113.7a: an ability whose source has left still
/// resolves, and that incarnation's earlier choices are still illegal options;
/// CR 400.7: a source that blinked back is a NEW object with no history, so its
/// empty history must not stand in for the old one's.
///
/// Authority order: a latched trigger source decides its own incarnation
/// ([`TriggerSourceContext::source_read`]); an activated ability's captured
/// `source_incarnation` reads the live object only while it is still that
/// incarnation, else that incarnation's exit last-known information
/// (`exit_lki_for_incarnation`). Only an ability with no captured incarnation
/// (an as-enters choice, which has no stack entry) reads the live battlefield
/// object.
fn source_chosen_card_names(
    state: &GameState,
    source_id: crate::types::identifiers::ObjectId,
    trigger_source: Option<&crate::types::game_state::TriggerSourceContext>,
    source_incarnation: Option<u64>,
) -> Vec<String> {
    use crate::types::game_state::TriggerSourceRead;
    let attributes: &[ChosenAttribute] = match (trigger_source, source_incarnation) {
        (Some(ctx), _) => match ctx.source_read(state) {
            TriggerSourceRead::ExactLive(object) => &object.chosen_attributes,
            TriggerSourceRead::Latched(ctx) => &ctx.lki.chosen_attributes,
        },
        (None, Some(incarnation)) => state
            .objects
            .get(&source_id)
            .filter(|object| object.incarnation == incarnation)
            .map(|object| object.chosen_attributes.as_slice())
            .or_else(|| {
                crate::game::filter::exit_lki_for_incarnation(state, source_id, incarnation)
                    .map(|lki| lki.chosen_attributes.as_slice())
            })
            .unwrap_or_default(),
        (None, None) => state
            .objects
            .get(&source_id)
            .filter(|object| object.zone == crate::types::zones::Zone::Battlefield)
            .map(|object| object.chosen_attributes.as_slice())
            .unwrap_or_default(),
    };
    attributes
        .iter()
        .filter_map(|attribute| match attribute {
            ChosenAttribute::CardName(name) => Some(name.clone()),
            _ => None,
        })
        .collect()
}

const FALLBACK_CREATURE_TYPES: &[&str] = &[
    "Human",
    "Elf",
    "Goblin",
    "Merfolk",
    "Zombie",
    "Soldier",
    "Wizard",
    "Dragon",
    "Angel",
    "Demon",
    "Beast",
    "Bird",
    "Cat",
    "Elemental",
    "Faerie",
    "Giant",
    "Knight",
    "Rogue",
    "Spirit",
    "Vampire",
    "Warrior",
];

const ODD_OR_EVEN: &[&str] = &["Odd", "Even"];

const BASIC_LAND_TYPES: &[&str] = &["Plains", "Island", "Swamp", "Mountain", "Forest"];
/// CR 702.158b: the three sector designations, in printed order.
const SECTOR_DESIGNATIONS: &[&str] = &["Alpha", "Beta", "Gamma"];

/// CR 205.3i: All land subtypes. Derived from `is_land_subtype()` in `types/card_type.rs`.
const LAND_TYPES: &[&str] = &[
    "Cave",
    "Desert",
    "Forest",
    "Gate",
    "Island",
    "Lair",
    "Locus",
    "Mine",
    "Mountain",
    "Plains",
    "Planet",
    "Power-Plant",
    "Sphere",
    "Swamp",
    "Tower",
    "Town",
    "Urza's",
];

/// Compute the valid options for a given choice type.
/// CR 609.3: a choice with no legal option does nothing — unless its value is
/// supplied by the player (`CardName` free text), where an empty engine list is
/// expected. The single authority shared by `Effect::Choose` and the CR 614.12a
/// pre-entry as-enters prompt (`replacement::as_enters_named_choice`).
pub(crate) fn named_choice_is_possible(choice_type: &ChoiceType, options: &[String]) -> bool {
    !options.is_empty() || choice_type.options_supplied_by_player()
}

/// CR 614.12a: the options an as-enters `Effect::Choose` offers, read before the
/// permanent enters. `None` when the choice is impossible (CR 609.3).
pub(crate) fn as_enters_choice_options(
    state: &GameState,
    choice_type: &ChoiceType,
    controller: PlayerId,
    source_id: crate::types::identifiers::ObjectId,
) -> Option<Vec<String>> {
    let options = compute_options(
        state,
        choice_type,
        controller,
        controller,
        source_id,
        None,
        None,
        &[],
    );
    named_choice_is_possible(choice_type, &options).then_some(options)
}

/// CR 700.2: The controller of a modal spell or ability chooses options as part of
/// casting or resolution. If an option would be illegal, it can't be chosen.
///
/// `prior_choices` is the resolving ability's reference set
/// (`SpellContext::prior_player_choices`): the players its own earlier
/// `Choose(Player | Opponent)` instructions chose in this resolution, across
/// its repeat iterations and pauses, never another object's choice
/// (CR 608.2c + CR 608.2d). It is not the per-Choose anaphor binding
/// (`chosen_players`). `ChoiceType::Player` and `ChoiceType::Opponent` only
/// consult it when their `distinctness` is `DistinctFromPriorChoices` (the
/// Gluntch ordinal-cued "choose a second/third player" ruling, "three distinct
/// players"; Dack Fayden's "choose a different opponent"). The default
/// `Independent` distinctness never filters on it — the "Offering" cycle
/// ruling (Benevolent/Infernal/Intellectual/Sylvan Offering) confirms a
/// repeated "Choose an opponent." may pick the same player again. When
/// `DistinctFromPriorChoices` narrows the eligible set below what the card
/// asks for, the options list is empty and the choice (and its dependent
/// effect) does nothing — the standard empty-options path.
/// CR 608.2d: `choosing_player` is the resolved `Choose::chooser` — the player
/// who announces this choice — not necessarily the ability controller. Only
/// the chooser-relative arms (`Opponent`, restricted `Player`) read it; every
/// other arm is perspective-free. Callers with a controller-only choice pass
/// `ability.controller` unchanged.
/// CR 801.5a + CR 801.4/801.10: `controller` is the resolving ability's
/// controller — the offer's second observer. The `Opponent`/`Player` arms
/// offer chooser-range ∩ controller-range (dual-range); every other arm is
/// 801.5b-exempt and ignores both observers.
// The C1 dual-range observer is an 8th parameter; bundling would churn every
// call site for no behavior gain.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_options(
    state: &GameState,
    choice_type: &ChoiceType,
    choosing_player: PlayerId,
    controller: PlayerId,
    source_id: crate::types::identifiers::ObjectId,
    trigger_source: Option<&crate::types::game_state::TriggerSourceContext>,
    source_incarnation: Option<u64>,
    prior_choices: &[PlayerId],
) -> Vec<String> {
    match choice_type {
        // CR 205.3m: Creature types are shared between creature and kindred cards.
        // A non-empty `options` restricts the offered set to an explicit
        // Oracle-listed candidate list (A Killer Among Us' "secretly choose
        // Human, Merfolk, or Goblin"), preserving source order; empty ⇒ all
        // creature types (Morophon / Changeling).
        ChoiceType::CreatureType { options } => {
            if !options.is_empty() {
                options.clone()
            } else if state.all_creature_types.is_empty() {
                to_strings(FALLBACK_CREATURE_TYPES)
            } else {
                let mut types = state.all_creature_types.clone();
                types.sort();
                types.dedup();
                types
            }
        }
        // CR 105.1 + CR 105.4: A color choice is one of white, blue, black, red, or green.
        ChoiceType::Color { excluded } => ManaColor::ALL
            .iter()
            .filter(|color| !excluded.contains(color))
            .map(|color| color_name(*color).to_string())
            .collect(),
        // CR 702.158b: a sector choice is one of the three designations.
        ChoiceType::Sector => to_strings(SECTOR_DESIGNATIONS),
        ChoiceType::OddOrEven => to_strings(ODD_OR_EVEN),
        // CR 305.6: The basic land types are Plains, Island, Swamp, Mountain, and Forest.
        ChoiceType::BasicLandType => to_strings(BASIC_LAND_TYPES),
        // CR 205.2a: exact listed choices preserve printed order; the empty
        // form delegates to the engine's deliberately narrower generic policy.
        ChoiceType::CardType { options } => ChoiceType::legal_card_type_options(options)
            .into_iter()
            .map(|card_type| card_type.to_string())
            .collect(),
        // CR 201.4: the OPEN prompt's options are provided by the frontend from its
        // local card database. The engine sends an empty list to avoid serializing
        // 30k+ names every state update.
        //
        // A CLOSED, Oracle-listed domain is the opposite case: it is small, it is
        // printed on the card, and the engine is the only place that knows it, so
        // the engine enumerates it here in printed order.
        //
        // CR 608.2d + "...that hasn't been chosen": each successive COMMIT excludes
        // names already committed on this source across prior resolutions. Chosen
        // names persist as `ChosenAttribute::CardName` (bind_named_choice when
        // persist), so the legal domain is the printed list minus that history.
        // Exhausting it leaves an empty list → `choose::resolve` sets
        // `cost_payment_failed_flag` and no-ops, which is exactly Garth One-Eye
        // after all six names have been used (CR 609.3: the impossible choice does
        // as much as possible, which is nothing).
        //
        // BOUNDARY: source-global subtraction, mirroring the `NumberRange` arm
        // below. Safe for the current pool — a card with a
        // `DistinctFromSourceHistory` name choice AND a separate persisting name
        // choice on the same source would need a per-choice tag.
        ChoiceType::CardName {
            options,
            distinctness,
        } => match distinctness {
            crate::types::ability::NameDistinctness::Repeatable => options.clone(),
            crate::types::ability::NameDistinctness::DistinctFromSourceHistory => {
                let used =
                    source_chosen_card_names(state, source_id, trigger_source, source_incarnation);
                options
                    .iter()
                    .filter(|name| {
                        !used
                            .iter()
                            .any(|chosen| chosen.eq_ignore_ascii_case(name.as_str()))
                    })
                    .cloned()
                    .collect()
            }
        },
        ChoiceType::NumberRange {
            min,
            max,
            distinctness,
        } => match distinctness {
            // CR 107.1a/b: an UNBOUNDED range has no list to enumerate. Return
            // empty and let `options_supplied_by_player` route it to the
            // free-entry path (the same one `CardName` uses) — the client renders
            // a numeric input and the answer seam validates it. Materializing a
            // stand-in ceiling here is exactly the bug that made a legal choice
            // illegal on Wheel of Misfortune.
            _ if max.is_none() => Vec::new(),
            crate::types::ability::NumberDistinctness::Repeatable => (*min..=max.unwrap_or(*min))
                .map(|n| n.to_string())
                .collect(),
            // CR 609.3 + "...that hasn't been chosen": each successive COMMIT
            // excludes numbers already committed on this source across prior
            // resolutions. Chosen numbers persist as `ChosenAttribute::Number`
            // (bind_named_choice when persist), so the legal domain is
            // (min..=max) minus that history. When all are exhausted, options is
            // empty → `choose::resolve` sets `cost_payment_failed_flag` and
            // no-ops, blocking any dependent guess (CR 609.3).
            //
            // BOUNDARY: source-global subtraction; safe for the current pool
            // (only The Toymaker's Trap sets DistinctFromSourceHistory AND
            // re-chooses). If a card ever persists a number from one choice AND
            // offers a separate DistinctFromSourceHistory NumberRange on the same
            // source, scope the read to a per-choice tag.
            crate::types::ability::NumberDistinctness::DistinctFromSourceHistory => {
                let used: Vec<u32> = state
                    .objects
                    .get(&source_id)
                    .map(|o| {
                        o.chosen_attributes
                            .iter()
                            .filter_map(|a| match a {
                                ChosenAttribute::Number(n) => Some(*n),
                                _ => None,
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                (*min..=max.unwrap_or(*min))
                    .filter(|n| !used.contains(n))
                    .map(|n| n.to_string())
                    .collect()
            }
        },
        ChoiceType::Labeled { options } => options.clone(),
        ChoiceType::CardPredicate { options } | ChoiceType::CardPredicateGuess { options } => {
            ChoiceType::card_predicate_labels(options)
        }
        // CR 205.3i: Land types include the basic land types plus Cave, Desert, Gate, etc.
        ChoiceType::LandType => to_strings(LAND_TYPES),
        // CR 102.3: An opponent is any player not on the choosing player's team
        // (in a free-for-all game, every other player). `players::opponents`
        // already drops eliminated players (CR 104.3a — a player who loses
        // leaves the game and is no longer an opponent).
        // CR 608.2c: `DistinctFromPriorChoices` excludes players already chosen
        // earlier in this resolution; the default `Independent` does not (the
        // "Offering" cycle may repeat the same opponent).
        // CR 102.3 + CR 608.2d: When a `restriction` is present ("with the most
        // life among your opponents"), narrow the eligible set to opponents
        // satisfying that `PlayerFilter` — the controller then picks ONE of the
        // qualifying opponents (CR 608.2d handles ties), keeping it a single
        // pick rather than fanning the effect out to every tied opponent.
        // CR 608.2d: "The player can't choose an option that's illegal or impossible" —
        // a CHOICE, not a target (CR 115.10a), so the option list is the CHOOSABLE
        // opponents. The distinctness and restriction filters below are untouched.
        // CR 801.5a + CR 801.4/801.10 (dual-range): `choosable_opponents` is the
        // chooser half (P2-gated, chooser-relative); the controller half is the
        // retain below. The restriction stays SCOPE (chooser-relative), never
        // legality — range narrows candidacy, never re-scopes it.
        ChoiceType::Opponent {
            restriction,
            distinctness,
        } => {
            let range_snap = crate::game::range::snapshot_for_source(state, source_id);
            let base: Vec<PlayerId> = if range_snap.is_none() {
                players::opponents_unlimited(state, choosing_player)
                    .into_iter()
                    .filter(|&id| players::player_exists_for_choice(state, id))
                    .collect()
            } else {
                players::choosable_opponents(state, choosing_player)
            };
            base.iter()
                .filter(|id| crate::game::range::player_in_range_opt(range_snap, controller, **id))
                .filter(|id| {
                    *distinctness != PlayerChoiceDistinctness::DistinctFromPriorChoices
                        || !prior_choices.contains(id)
                })
                .filter(|id| {
                    restriction.as_ref().is_none_or(|filter| {
                        super::matches_player_scope(state, **id, filter, choosing_player, source_id)
                    })
                })
                .map(|id| id.0.to_string())
                .collect()
        }
        // CR 102.1: A player is one of the people in the game — so a seat that has LEFT
        // the game (CR 800.4) is not one of the people to choose among, and neither is a
        // phased-out seat (per the CR 702.26b MIRROR). CR 608.2d: the player can't choose
        // an illegal option. `state.seat_order` is NOT pruned on elimination by any
        // production writer, so without this conjunct the arm offers eliminated seats —
        // a defect independent of phasing, and one every sibling choice seam already
        // avoids.
        // CR 608.2c: `DistinctFromPriorChoices` (Gluntch's "choose a
        // second/third player") excludes players already chosen earlier in
        // this resolution; the default `Independent` does not.
        // CR 801.5a + CR 801.4/801.10 (dual-range): existence first, then the
        // chooser half and the controller half; distinctness subtracts last.
        ChoiceType::Player { distinctness } => state
            .seat_order
            .iter()
            .filter(|&&id| players::player_exists_for_choice(state, id))
            .filter(|&&id| {
                crate::game::range::player_in_range_opt(
                    crate::game::range::snapshot_for_source(state, source_id),
                    choosing_player,
                    id,
                )
            })
            .filter(|&&id| {
                crate::game::range::player_in_range_opt(
                    crate::game::range::snapshot_for_source(state, source_id),
                    controller,
                    id,
                )
            })
            .filter(|id| {
                *distinctness != PlayerChoiceDistinctness::DistinctFromPriorChoices
                    || !prior_choices.contains(id)
            })
            .map(|id| id.0.to_string())
            .collect(),
        ChoiceType::TwoColors => two_color_options(),
        ChoiceType::Word | ChoiceType::Artist => Vec::new(),
        // CR 608.2d: "Choose an ability the target has, then remove it" —
        // option labels come from the typed `Keyword` list emitted by the
        // converter. Empty option lists are legal (the choice resolves with
        // no options, and the dependent effect is a no-op). For `count > 1`
        // (Greymond's "choose two abilities from among ...") each option is a
        // comma-joined unordered count-combination of the keyword names, so the
        // player makes a single selection of the whole group.
        ChoiceType::Keyword { options, count } => {
            if *count > 1 {
                keyword_choice_options(options, *count)
            } else {
                options.iter().map(|kw| kw.to_string()).collect()
            }
        }
        // CR 608.2d + CR 122.1: the concrete counter-kind option list is baked
        // into the `ChoiceType` at resolution by `choose_counter_kind::resolve`
        // (enumerated from the target object's counters), so render it directly.
        ChoiceType::CounterKind { options } => {
            options.iter().map(|k| k.as_str().into_owned()).collect()
        }
    }
}

fn to_strings(strs: &[&str]) -> Vec<String> {
    strs.iter().map(|&s| s.to_string()).collect()
}

fn color_name(color: ManaColor) -> &'static str {
    match color {
        ManaColor::White => "White",
        ManaColor::Blue => "Blue",
        ManaColor::Black => "Black",
        ManaColor::Red => "Red",
        ManaColor::Green => "Green",
    }
}

/// Generate all 10 two-color combinations from the 5 mana colors.
/// Order within a pair doesn't matter, so we use ordered pairs (i < j).
fn two_color_options() -> Vec<String> {
    let mut options = Vec::with_capacity(10);
    let colors: Vec<_> = ManaColor::ALL
        .iter()
        .map(|color| color_name(*color))
        .collect();
    for (i, &c1) in colors.iter().enumerate() {
        for &c2 in &colors[i + 1..] {
            options.push(format!("{c1}, {c2}"));
        }
    }
    options
}

/// CR 608.2d: Generate every comma-joined unordered `count`-combination of the
/// keyword option list (Greymond's "choose two abilities from among first
/// strike, vigilance, and lifelink" → `["First Strike, Vigilance", "First
/// Strike, Lifelink", "Vigilance, Lifelink"]`). Mirrors `two_color_options`:
/// order within a combination doesn't matter, so combinations use ascending
/// index tuples (no permutations). The resulting comma-joined string is one
/// selectable option; `bind_named_choice` splits it back into individual
/// `ChosenAttribute::Keyword` entries at resolution.
///
/// INVARIANT: this `", "`-join / split round-trip is only safe because every
/// keyword admitted by the parser (`parse_granted_keyword_fragment`) has a
/// comma-free `Display` string. A future "choose N abilities" list that admits
/// a Debug-fallback keyword whose `Display` contains a comma would mis-tokenize
/// — keep the parser's keyword allowlist comma-free, or persist structured
/// tokens instead of a joined string.
fn keyword_choice_options(
    options: &[crate::types::keywords::Keyword],
    count: usize,
) -> Vec<String> {
    let names: Vec<String> = options.iter().map(|kw| kw.to_string()).collect();
    let mut result = Vec::new();
    let mut indices: Vec<usize> = (0..count).collect();
    if count == 0 || count > names.len() {
        return result;
    }
    loop {
        result.push(
            indices
                .iter()
                .map(|&i| names[i].clone())
                .collect::<Vec<_>>()
                .join(", "),
        );
        // Advance the combination indices (lexicographic next-combination).
        let mut i = count;
        loop {
            if i == 0 {
                return result;
            }
            i -= 1;
            if indices[i] != i + names.len() - count {
                break;
            }
        }
        indices[i] += 1;
        for j in (i + 1)..count {
            indices[j] = indices[j - 1] + 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ability::BasicLandType;
    use crate::types::card_type::CoreType;
    use crate::types::identifiers::ObjectId;
    use crate::types::player::PlayerId;

    fn make_choose_ability(choice_type: ChoiceType) -> ResolvedAbility {
        ResolvedAbility::new(
            Effect::Choose {
                chooser: crate::types::ability::ControllerRef::You,
                choice_type,
                persist: false,
                selection: crate::types::ability::TargetSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
    }

    /// CR 608.2d then CR 607.2d: an answer given in this resolution wins, whether or
    /// not its chooser had a source to persist it on; otherwise the source's oldest
    /// (linked) answer is read.
    #[test]
    fn resolution_chosen_color_prefers_this_resolution_then_the_linked_answer() {
        let mut state = GameState::new_two_player(42);
        let mut source = |name: &str, colors: &[ManaColor]| {
            let id = crate::game::zones::create_object(
                &mut state,
                crate::types::identifiers::CardId(1),
                PlayerId(0),
                name.to_string(),
                crate::types::zones::Zone::Battlefield,
            );
            state.objects.get_mut(&id).unwrap().chosen_attributes =
                colors.iter().map(|c| ChosenAttribute::Color(*c)).collect();
            id
        };
        let linked = source("Linked", &[ManaColor::Blue, ManaColor::Green]);
        let bare = source("Bare", &[]);

        assert_eq!(
            resolution_chosen_color(&state, linked),
            Some(ManaColor::Blue)
        );
        assert_eq!(resolution_chosen_color(&state, bare), None);

        bind_named_choice(&mut state, &ChoiceType::color(), "Red", None, None, None);
        assert_eq!(
            resolution_chosen_color(&state, linked),
            Some(ManaColor::Red)
        );
        assert_eq!(resolution_chosen_color(&state, bare), Some(ManaColor::Red));
        assert!(state.objects[&bare].chosen_attributes.is_empty());
    }

    /// T9a (BUILDING BLOCK) — CR 607.2d + CR 400.7 + CR 608.2d. `Color`
    /// ACCUMULATES on re-choose, like the kinds whose readers depend on
    /// history; the `Keyword` arm above (current-only) is the one that still
    /// replaces.
    ///
    /// This is the invariant the three accessors over `ChosenAttribute::Color`
    /// rest on: `GameObject::chosen_color` (CR 607.2d, oldest-since-entry),
    /// `choose::resolution_chosen_color` (CR 608.2d, this resolution), and
    /// `GameObject::current_chosen_color` (the current answer, newest) each
    /// read a different end of the SAME list — which requires the list to be
    /// a history, not a single slot. The accumulating rows below are the
    /// paired positives — without them a `retain` that cleared everything
    /// would pass the first row alone.
    #[test]
    fn apply_choice_attributes_accumulates_color_and_preserves_the_accumulating_kinds() {
        // THE ROW THAT FLIPS if the accumulate-on-Color change is reverted:
        // the second answer is appended behind the first, not replacing it.
        let mut colors = Vec::new();
        apply_choice_attributes(&mut colors, &ChoiceType::color(), "Blue");
        assert_eq!(colors, vec![ChosenAttribute::Color(ManaColor::Blue)]);
        apply_choice_attributes(&mut colors, &ChoiceType::color(), "Red");
        assert_eq!(
            colors,
            vec![
                ChosenAttribute::Color(ManaColor::Blue),
                ChosenAttribute::Color(ManaColor::Red),
            ],
            "CR 607.2d + CR 608.2d: a second colour choice must ACCUMULATE behind the first, not replace it"
        );

        // POSITIVE: a `Color` write leaves a DIFFERENT chosen-attribute kind on
        // the same object alone — the retain is discriminant-scoped, which is
        // what keeps the multi-attribute as-enters cards (Call to Arms,
        // Riptide Replicator) correct.
        let mut mixed = vec![ChosenAttribute::CreatureType("Goblin".to_string())];
        apply_choice_attributes(&mut mixed, &ChoiceType::color(), "Green");
        assert_eq!(
            mixed,
            vec![
                ChosenAttribute::CreatureType("Goblin".to_string()),
                ChosenAttribute::Color(ManaColor::Green),
            ],
            "the Color retain must not disturb another attribute kind"
        );

        // POSITIVE: `CardName` is a LAST-match (`.rev()`) read, so its history
        // must survive.
        let name_choice = ChoiceType::card_name();
        let mut names = Vec::new();
        apply_choice_attributes(&mut names, &name_choice, "Shock");
        apply_choice_attributes(&mut names, &name_choice, "Bolt");
        assert_eq!(
            names.len(),
            2,
            "CardName still accumulates — its reader takes the LAST: {names:?}"
        );

        // POSITIVE: CR 608.2d — a distinct-from-history number MUST accumulate,
        // because the source's prior picks are what make those options illegal
        // for the next choice ("a number that hasn't been chosen").
        let distinct = ChoiceType::NumberRange {
            min: 0,
            max: Some(9),
            distinctness: crate::types::ability::NumberDistinctness::DistinctFromSourceHistory,
        };
        let mut numbers = Vec::new();
        apply_choice_attributes(&mut numbers, &distinct, "3");
        apply_choice_attributes(&mut numbers, &distinct, "7");
        assert_eq!(
            numbers.len(),
            2,
            "a distinct-from-history number must keep its history: {numbers:?}"
        );

        // POSITIVE: the pre-existing `Keyword` arm is unchanged.
        let keyword_choice = ChoiceType::Keyword {
            options: vec![
                crate::types::keywords::Keyword::FirstStrike,
                crate::types::keywords::Keyword::Vigilance,
            ],
            count: 1,
        };
        let mut keywords = Vec::new();
        apply_choice_attributes(
            &mut keywords,
            &keyword_choice,
            &crate::types::keywords::Keyword::FirstStrike.to_string(),
        );
        apply_choice_attributes(
            &mut keywords,
            &keyword_choice,
            &crate::types::keywords::Keyword::Vigilance.to_string(),
        );
        assert_eq!(
            keywords.len(),
            1,
            "the Keyword arm still replaces: {keywords:?}"
        );

        // NEGATIVE: an unparseable answer produces no attributes, so the
        // destination is left exactly as it was — the early return must not
        // clear a prior colour.
        let mut kept = vec![ChosenAttribute::Color(ManaColor::White)];
        apply_choice_attributes(&mut kept, &ChoiceType::color(), "Chartreuse");
        assert_eq!(
            kept,
            vec![ChosenAttribute::Color(ManaColor::White)],
            "an empty answer set must leave the destination untouched"
        );
    }

    fn chosen_subtype_source(state: &mut GameState, attributes: Vec<ChosenAttribute>) -> ObjectId {
        let object_id = ObjectId(510);
        let mut object = crate::game::game_object::GameObject::new(
            object_id,
            crate::types::identifiers::CardId(510),
            PlayerId(0),
            "Shapeshifter".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        object.chosen_attributes = attributes;
        state.objects.insert(object_id, object);
        object_id
    }

    /// CR 608.2d then CR 607.2d: THIS resolution's `persist: false` creature-type
    /// answer (`last_named_choice`) wins over the source's linked answer, and the
    /// linked answer is the fallback when the resolution announced none.
    #[test]
    fn resolution_chosen_subtype_prefers_this_resolution_then_falls_back_to_source() {
        let mut state = GameState::new_two_player(42);
        let source = chosen_subtype_source(
            &mut state,
            vec![ChosenAttribute::CreatureType("Zombie".to_string())],
        );

        // (a) this resolution announced Elf → Elf, not the source's Zombie.
        state.last_named_choice = Some(ChoiceValue::CreatureType("Elf".to_string()));
        assert_eq!(
            resolution_chosen_subtype(&state, source, &ChosenSubtypeKind::CreatureType),
            Some("Elf".to_string()),
        );

        // (b) no resolution answer → the source's linked Zombie.
        state.last_named_choice = None;
        assert_eq!(
            resolution_chosen_subtype(&state, source, &ChosenSubtypeKind::CreatureType),
            Some("Zombie".to_string()),
        );
    }

    /// A resolution answer of the OTHER subtype kind is not read as this kind,
    /// and a land-type answer is projected for both land readers.
    #[test]
    fn resolution_chosen_subtype_reads_only_the_matching_kind() {
        let mut state = GameState::new_two_player(42);
        let source = chosen_subtype_source(&mut state, Vec::new());
        state.last_named_choice = Some(ChoiceValue::BasicLandType(BasicLandType::Island));

        // (c) a basic-land-type answer is not a creature type; empty source → None.
        assert_eq!(
            resolution_chosen_subtype(&state, source, &ChosenSubtypeKind::CreatureType),
            None,
        );
        // (d) the land readers project the answer.
        assert_eq!(
            resolution_chosen_basic_land_type(&state, source),
            Some(BasicLandType::Island),
        );
        assert_eq!(
            resolution_chosen_subtype(&state, source, &ChosenSubtypeKind::BasicLandType),
            Some("Island".to_string()),
        );
    }

    fn exact_choice_source(state: &GameState, object_id: ObjectId) -> NamedChoiceSource {
        let context = crate::game::triggers::trigger_source_context_for_latch(
            state,
            state.objects.get(&object_id).unwrap(),
        );
        NamedChoiceSource::from_trigger_source(
            context,
            NamedChoiceSourceBinding::ExactObjectAndResolution,
        )
    }

    /// CR 607.2d / CR 607.2m (by analogy): `bind_named_choice` routes an anchor
    /// label to the PLAYER when `persist_player` is set (never to the object),
    /// to the OBJECT otherwise, and replaces on re-choose per player.
    #[test]
    fn bind_named_choice_routes_per_player_vs_object() {
        let mut state = GameState::new_two_player(42);
        let obj_id = ObjectId(500);
        let obj = crate::game::game_object::GameObject::new(
            obj_id,
            crate::types::identifiers::CardId(500),
            PlayerId(0),
            "Anchor Plane".to_string(),
            crate::types::zones::Zone::Command,
        );
        state.objects.insert(obj_id, obj);
        let labeled = ChoiceType::Labeled {
            options: vec!["Green anchor".to_string(), "Red waterfall".to_string()],
        };

        // Per-player: Label lands on players[0], object stays empty.
        let mut player_source = exact_choice_source(&state, obj_id);
        player_source.binding = NamedChoiceSourceBinding::ResolutionContext;
        bind_named_choice(
            &mut state,
            &labeled,
            "Green anchor",
            Some(&mut player_source),
            Some(PlayerId(0)),
            None,
        );
        assert!(crate::game::players::player_last_chose_label(
            &state,
            PlayerId(0),
            "Green anchor"
        ));
        assert!(
            state
                .objects
                .get(&obj_id)
                .unwrap()
                .chosen_attributes
                .is_empty(),
            "per-player anchor must NOT land on the plane object"
        );

        // Re-choose replaces the prior per-player Label (exactly one anchor).
        bind_named_choice(
            &mut state,
            &labeled,
            "Red waterfall",
            Some(&mut player_source),
            Some(PlayerId(0)),
            None,
        );
        assert!(crate::game::players::player_last_chose_label(
            &state,
            PlayerId(0),
            "Red waterfall"
        ));
        assert!(!crate::game::players::player_last_chose_label(
            &state,
            PlayerId(0),
            "Green anchor"
        ));

        // Exact-object persistence: Label lands on the captured object.
        let mut object_source = exact_choice_source(&state, obj_id);
        bind_named_choice(
            &mut state,
            &labeled,
            "Green anchor",
            Some(&mut object_source),
            None,
            None,
        );
        assert!(state
            .objects
            .get(&obj_id)
            .unwrap()
            .chosen_attributes
            .iter()
            .any(|a| matches!(a, ChosenAttribute::Label(l) if l == "Green anchor")));
    }

    #[test]
    fn exact_named_choice_never_mutates_a_same_id_higher_incarnation() {
        let mut state = GameState::new_two_player(42);
        let object_id = ObjectId(501);
        state.objects.insert(
            object_id,
            crate::game::game_object::GameObject::new(
                object_id,
                crate::types::identifiers::CardId(501),
                PlayerId(0),
                "Exact Choice Source".to_string(),
                crate::types::zones::Zone::Command,
            ),
        );
        let mut source = exact_choice_source(&state, object_id);
        state.objects.get_mut(&object_id).unwrap().incarnation += 1;

        bind_named_choice(
            &mut state,
            &ChoiceType::Labeled {
                options: vec!["One".to_string()],
            },
            "One",
            Some(&mut source),
            None,
            None,
        );

        assert!(
            state.objects[&object_id].chosen_attributes.is_empty(),
            "an exact prompt source must not mutate a same-id higher incarnation"
        );
    }

    #[test]
    fn choose_creature_type_sets_named_choice() {
        let mut state = GameState::new_two_player(42);
        state.all_creature_types = vec!["Elf".to_string(), "Goblin".to_string()];

        let ability = make_choose_ability(ChoiceType::creature_type());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::NamedChoice {
                substituted_quality: _,
                purpose: _,
                prior_quality_choices: _,
                decision_subject_id: _,
                free_entry: _,
                player,
                choice_type,
                options,
                source,
                persist_player,
            } => {
                assert_eq!(*player, PlayerId(0));
                assert_eq!(*choice_type, ChoiceType::creature_type());
                assert!(options.iter().any(|i: &String| i == "Elf"));
                assert!(options.iter().any(|i: &String| i == "Goblin"));
                assert!(source.is_none());
                assert_eq!(*persist_player, None);
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn choose_color_offers_five_colors() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::color());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(options.len(), 5);
                assert!(options.iter().any(|i: &String| i == "White"));
                assert!(options.iter().any(|i: &String| i == "Blue"));
                assert!(options.iter().any(|i: &String| i == "Black"));
                assert!(options.iter().any(|i: &String| i == "Red"));
                assert!(options.iter().any(|i: &String| i == "Green"));
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn choose_color_with_excluded_color_offers_remaining_colors() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::color_excluding(vec![ManaColor::White]));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::NamedChoice {
                free_entry: None,
                choice_type,
                options,
                ..
            } => {
                assert_eq!(
                    *choice_type,
                    ChoiceType::Color {
                        excluded: vec![ManaColor::White],
                    }
                );
                assert_eq!(options, &["Blue", "Black", "Red", "Green"]);
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn choose_odd_or_even_offers_two_options() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::OddOrEven);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(options, &["Odd", "Even"]);
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn choose_basic_land_type_offers_five_types() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::BasicLandType);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(options.len(), 5);
                assert!(options.iter().any(|i: &String| i == "Forest"));
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn choose_card_type_offers_seven_types() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::card_type());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(options.len(), 7);
                assert!(options.iter().any(|i: &String| i == "Creature"));
                assert!(options.iter().any(|i: &String| i == "Instant"));
                assert!(!options.iter().any(|i: &String| i == "Battle"));
                assert!(!options.iter().any(|i: &String| i == "Kindred"));
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    // CR 205.2a: Archon of Valor's Reach uses its printed positive domain.
    #[test]
    fn choose_card_type_explicit_domain_excludes_restricted_types() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::card_type_from(vec![
            CoreType::Artifact,
            CoreType::Enchantment,
            CoreType::Instant,
            CoreType::Planeswalker,
            CoreType::Sorcery,
        ]));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(options.len(), 5);
                assert!(!options.iter().any(|i: &String| i == "Creature"));
                assert!(!options.iter().any(|i: &String| i == "Land"));
                assert!(options.iter().any(|i: &String| i == "Planeswalker"));
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn choose_explicit_card_types_preserves_source_order_and_domain() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::card_type_from(vec![
            CoreType::Sorcery,
            CoreType::Artifact,
            CoreType::Creature,
            CoreType::Enchantment,
            CoreType::Instant,
        ]));
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(
                    options,
                    &["Sorcery", "Artifact", "Creature", "Enchantment", "Instant"]
                );
                assert!(!options.iter().any(|i: &String| i == "Land"));
                assert!(!options.iter().any(|i: &String| i == "Planeswalker"));
            }
            other => panic!("Expected NamedChoice, got {other:?}"),
        }
    }

    #[test]
    fn choose_creature_type_with_empty_all_types_uses_fallback() {
        let mut state = GameState::new_two_player(42);
        // all_creature_types is empty by default
        let ability = make_choose_ability(ChoiceType::creature_type());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert!(!options.is_empty());
                assert!(options.iter().any(|i: &String| i == "Human"));
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn choose_card_name_sends_empty_options() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::card_name());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::NamedChoice {
                free_entry: None,
                choice_type,
                options,
                ..
            } => {
                assert_eq!(*choice_type, ChoiceType::card_name());
                assert!(options.is_empty());
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn resolve_emits_effect_resolved_event() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::color());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();

        assert_eq!(events.len(), 1);
        match &events[0] {
            GameEvent::EffectResolved {
                kind, source_id, ..
            } => {
                assert_eq!(*kind, EffectKind::Choose);
                assert_eq!(*source_id, ObjectId(100));
            }
            other => panic!("Expected EffectResolved, got {:?}", other),
        }
    }

    #[test]
    fn choose_number_range_generates_options() {
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::Choose {
                chooser: crate::types::ability::ControllerRef::You,
                choice_type: ChoiceType::NumberRange {
                    min: 0,
                    max: Some(5),
                    distinctness: crate::types::ability::NumberDistinctness::Repeatable,
                },
                persist: false,
                selection: crate::types::ability::TargetSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(options, &["0", "1", "2", "3", "4", "5"]);
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn number_range_distinctness_excludes_committed_history() {
        // CR 609.3: a DistinctFromSourceHistory domain excludes numbers already
        // committed on the source; Repeatable ignores history.
        let mut state = GameState::new_two_player(42);
        let source_id = ObjectId(100);
        let mut obj = crate::game::game_object::GameObject::new(
            source_id,
            crate::types::identifiers::CardId(0),
            PlayerId(0),
            "Source".to_string(),
            crate::types::zones::Zone::Battlefield,
        );
        obj.chosen_attributes
            .push(crate::types::ability::ChosenAttribute::Number(2));
        obj.chosen_attributes
            .push(crate::types::ability::ChosenAttribute::Number(4));
        state.objects.insert(source_id, obj);

        let distinct = ChoiceType::NumberRange {
            min: 1,
            max: Some(5),
            distinctness: crate::types::ability::NumberDistinctness::DistinctFromSourceHistory,
        };
        assert_eq!(
            compute_options(
                &state,
                &distinct,
                PlayerId(0),
                PlayerId(0),
                source_id,
                None,
                None,
                &[]
            ),
            vec!["1", "3", "5"],
            "committed 2 and 4 are excluded"
        );

        // Same history under Repeatable: full range is still offered.
        let repeatable = ChoiceType::NumberRange {
            min: 1,
            max: Some(5),
            distinctness: crate::types::ability::NumberDistinctness::Repeatable,
        };
        assert_eq!(
            compute_options(
                &state,
                &repeatable,
                PlayerId(0),
                PlayerId(0),
                source_id,
                None,
                None,
                &[]
            ),
            vec!["1", "2", "3", "4", "5"],
            "Repeatable ignores source history"
        );
    }

    #[test]
    fn compute_options_sector_offers_the_three_designations() {
        // CR 702.158b: a sector choice offers exactly Alpha/Beta/Gamma in
        // printed order, regardless of source state.
        let state = GameState::new_two_player(42);
        assert_eq!(
            compute_options(
                &state,
                &ChoiceType::sector(),
                PlayerId(0),
                PlayerId(0),
                ObjectId(100),
                None,
                None,
                &[]
            ),
            vec!["Alpha", "Beta", "Gamma"],
        );
    }

    #[test]
    fn choose_labeled_uses_provided_options() {
        let mut state = GameState::new_two_player(42);
        let ability = ResolvedAbility::new(
            Effect::Choose {
                chooser: crate::types::ability::ControllerRef::You,
                choice_type: ChoiceType::Labeled {
                    options: vec!["Left".to_string(), "Right".to_string()],
                },
                persist: false,
                selection: crate::types::ability::TargetSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(options, &["Left", "Right"]);
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn land_nonland_guess_carries_source_context_without_persisting() {
        let mut state = GameState::new_two_player(42);
        state.objects.insert(
            ObjectId(100),
            crate::game::game_object::GameObject::new(
                ObjectId(100),
                crate::types::identifiers::CardId(100),
                PlayerId(1),
                "Guess Source".to_string(),
                crate::types::zones::Zone::Battlefield,
            ),
        );
        let ability = ResolvedAbility::new(
            Effect::Choose {
                chooser: crate::types::ability::ControllerRef::You,
                choice_type: ChoiceType::CardPredicateGuess {
                    options: ChoiceType::land_or_nonland_card_predicate_options(),
                },
                persist: false,
                selection: crate::types::ability::TargetSelectionMode::Chosen,
            },
            vec![],
            ObjectId(100),
            PlayerId(1),
        );
        let mut events = Vec::new();

        resolve(&mut state, &ability, &mut events).unwrap();

        match &state.waiting_for {
            WaitingFor::NamedChoice {
                substituted_quality: _,
                purpose: _,
                prior_quality_choices: _,
                decision_subject_id: _,
                free_entry: _,
                player,
                choice_type,
                options,
                source,
                persist_player,
            } => {
                assert_eq!(*player, PlayerId(1));
                assert_eq!(
                    *choice_type,
                    ChoiceType::CardPredicateGuess {
                        options: ChoiceType::land_or_nonland_card_predicate_options()
                    }
                );
                assert_eq!(
                    options,
                    &ChoiceType::card_predicate_labels(
                        &ChoiceType::land_or_nonland_card_predicate_options()
                    )
                );
                assert!(matches!(
                    source,
                    Some(NamedChoiceSource {
                        binding: NamedChoiceSourceBinding::ResolutionContext,
                        ..
                    })
                ));
                assert_eq!(*persist_player, None);
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn choose_land_type_offers_all_land_types() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::LandType);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert!(options.iter().any(|i: &String| i == "Plains"));
                assert!(options.iter().any(|i: &String| i == "Forest"));
                assert!(options.iter().any(|i: &String| i == "Sphere"));
                assert!(options.iter().any(|i: &String| i == "Urza's"));
                assert!(options.len() >= 14);
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn choose_opponent_lists_opponents() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::opponent());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                // Player 0 is controller, so opponent is player 1
                assert_eq!(options, &["1"]);
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    /// Issue #6381 (Benevolent Offering): the "Offering" cycle ruling —
    /// "You may choose the same opponent for each of the effects, or you may
    /// choose different opponents" — means the default `Independent`
    /// distinctness must NOT exclude an opponent chosen by an earlier
    /// `Choose(Opponent)` in the same resolution. In a two-player game this is
    /// the difference between a legal repeat pick (correct) and an impossible
    /// no-op second choice (the reported bug).
    #[test]
    fn choose_opponent_independent_by_default_allows_repeat_choice() {
        let mut state = GameState::new_two_player(42);
        let mut ability = make_choose_ability(ChoiceType::opponent());
        ability.context.prior_player_choices = vec![PlayerId(1)];
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(
                    options,
                    &["1"],
                    "the previously-chosen opponent must remain a legal repeat pick"
                );
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    /// The shared 5-seat choice-legality board: P0 controller, **P1 phased out** through
    /// the production API, **P2 eliminated**, P3/P4 valid.
    ///
    /// FIVE seats, not three, and that is a reach-guard rather than padding: `resolve`
    /// early-returns when `options.is_empty()` and never publishes `NamedChoice` at all,
    /// so a board narrow enough to empty the list would make every exclusion assertion
    /// below pass vacuously.
    fn choice_legality_board() -> GameState {
        use crate::types::format::FormatConfig;
        let mut state = GameState::new(FormatConfig::standard(), 5, 42);
        let mut events = Vec::new();

        // Anti-vacuity on the SETUP, asserted before anything is measured:
        // `phase_out_player` returns the ids it transitioned, so a setup that silently
        // no-opped fails loudly here instead of quietly weakening the row.
        let transitioned =
            crate::game::phasing::phase_out_player(&mut state, PlayerId(1), &mut events);
        assert_eq!(
            transitioned,
            vec![PlayerId(1)],
            "phase_out_player must actually transition P1"
        );
        assert!(
            state.players[1].is_phased_out(),
            "P1 must read as phased out after the production call"
        );

        crate::game::elimination::eliminate_player(
            &mut state,
            PlayerId(2),
            crate::types::events::LossReason::Conceded,
            &mut events,
        );
        assert!(
            state.players[2].is_eliminated,
            "P2 must read as eliminated after the production call"
        );
        state
    }

    /// CR 102.1 ("a player is one of the people in the game") + CR 608.2d ("the player
    /// can't choose an option that's illegal or impossible"): "choose a player" must offer
    /// neither an eliminated nor a phased-out seat.
    ///
    /// TWO INDEPENDENT BEHAVIOUR CHANGES, and this row asserts both. The eliminated seat
    /// `"2"` was offered at HEAD — a strictly-live CR 102.1 defect with nothing to do with
    /// phasing, because `state.seat_order` is not pruned on elimination and this arm
    /// filtered only on the prior-choice list. The phased-out seat `"1"` is the phasing half.
    ///
    /// Total equality, never `!contains`: exclusion AND identity in one assertion.
    ///
    /// REVERT-PROBE: restore the raw `state.seat_order.iter()` ⇒ `"1"` and `"2"` both
    /// reappear ⇒ FAILS. SECOND, NARROWER REVERT-PROBE: replace `player_exists_for_choice`
    /// with bare `is_alive` ⇒ `"1"` reappears while `"2"` stays out ⇒ FAILS. The second
    /// probe is what stops either behaviour change being credited to the other.
    #[test]
    fn choose_a_player_offers_neither_an_eliminated_nor_a_phased_out_seat() {
        let mut state = choice_legality_board();
        let ability = make_choose_ability(ChoiceType::player());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(
                    options,
                    &["0", "3", "4"],
                    "phased-out P1 and eliminated P2 are out; the controller and both \
                     valid seats are in"
                );
            }
            other => panic!("Expected NamedChoice, got {other:?}"),
        }
    }

    /// CR 608.2d: "choose an opponent" must offer neither an eliminated nor a phased-out
    /// seat.
    ///
    /// R4n and R4m are each other's ATTRIBUTION CONTROL: same board, same resolver, same
    /// `compute_options` call, differing only in the `ChoiceType` arm — so a green pair
    /// proves each fix landed on the arm it claims to rather than on shared machinery.
    ///
    /// REVERT-PROBE: restore `players::opponents` at the `ChoiceType::Opponent` arm ⇒
    /// `"1"` reappears ⇒ FAILS.
    #[test]
    fn choose_an_opponent_offers_neither_an_eliminated_nor_a_phased_out_seat() {
        let mut state = choice_legality_board();
        let ability = make_choose_ability(ChoiceType::opponent());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(
                    options,
                    &["3", "4"],
                    "phased-out P1 and eliminated P2 are out; both valid opponents are in"
                );
            }
            other => panic!("Expected NamedChoice, got {other:?}"),
        }
    }

    #[test]
    fn choose_player_lists_all_players() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::player());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(options.len(), 2);
                assert!(options.iter().any(|i: &String| i == "0"));
                assert!(options.iter().any(|i: &String| i == "1"));
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn choose_player_independent_by_default_allows_repeat_choice() {
        // The default `Independent` distinctness (bare "choose a player") does
        // NOT exclude a player already chosen earlier in this resolution —
        // only the ordinal-cued `DistinctFromPriorChoices` (Gluntch) does.
        let mut state = GameState::new_two_player(42);
        let mut ability = make_choose_ability(ChoiceType::player());
        ability.context.prior_player_choices = vec![PlayerId(0)];
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(options.len(), 2);
                assert!(options.iter().any(|i: &String| i == "0"));
                assert!(options.iter().any(|i: &String| i == "1"));
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn choose_player_distinct_from_prior_excludes_already_chosen_players() {
        // CR 608.2c + Gluntch ruling ("choose a second/third player"): a
        // successive `DistinctFromPriorChoices` pick omits players already
        // chosen earlier in the same resolution.
        let mut state = GameState::new_two_player(42);
        let mut ability = make_choose_ability(ChoiceType::player_distinct_from_prior());
        ability.context.prior_player_choices = vec![PlayerId(0)];
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(options, &["1"]);
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    #[test]
    fn choose_player_distinct_from_prior_with_all_players_chosen_resolves_as_no_op() {
        // CR 609.3 (issue #3040): when every eligible player is already chosen,
        // the engine-enumerated option set is empty — choosing is impossible, so
        // the choice does nothing and resolution continues. It must NOT raise a
        // `WaitingFor::NamedChoice` with no options, which would wedge the game
        // (the legal-action enumerator yields no `ChooseOption` to advance it).
        let mut state = GameState::new_two_player(42);
        // A non-Priority sentinel so we can prove `resolve` doesn't install the
        // empty `NamedChoice` and doesn't otherwise touch `waiting_for`.
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let mut ability = make_choose_ability(ChoiceType::player_distinct_from_prior());
        ability.context.prior_player_choices = vec![PlayerId(0), PlayerId(1)];
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(
            !matches!(state.waiting_for, WaitingFor::NamedChoice { .. }),
            "an impossible choice must not wedge on an empty NamedChoice"
        );
        // The effect still resolved (CR 609.3 "as much as possible" = nothing).
        assert!(events
            .iter()
            .any(|e| matches!(e, GameEvent::EffectResolved { .. })));
    }

    #[test]
    fn choose_empty_keyword_list_resolves_as_no_op() {
        // CR 609.3 + CR 608.2d (issue #3040): "choose an ability the target has"
        // with no removable abilities enumerates to an empty option set. The
        // choice is impossible, so it resolves as a no-op rather than emitting an
        // unsatisfiable `NamedChoice`.
        let mut state = GameState::new_two_player(42);
        state.waiting_for = WaitingFor::Priority {
            player: PlayerId(0),
        };
        let ability = make_choose_ability(ChoiceType::Keyword {
            options: vec![],
            count: 1,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(
            !matches!(state.waiting_for, WaitingFor::NamedChoice { .. }),
            "an empty keyword choice must not wedge on an empty NamedChoice"
        );
    }

    #[test]
    fn choose_card_name_with_empty_options_still_prompts() {
        // CR 609.3 boundary: `CardName` options are supplied by the frontend's
        // card database at runtime, so an empty engine list is expected, not
        // impossible. The no-op short-circuit must NOT fire here — the prompt
        // still goes up so the player can name a card.
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::card_name());
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        assert!(
            matches!(state.waiting_for, WaitingFor::NamedChoice { .. }),
            "CardName is player-supplied — empty engine options must still prompt"
        );
    }

    #[test]
    fn choose_two_colors_offers_ten_combinations() {
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::TwoColors);
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                // C(5,2) = 10 unique pairs
                assert_eq!(options.len(), 10);
                assert!(options.iter().any(|i: &String| i == "White, Blue"));
                assert!(options.iter().any(|i: &String| i == "Red, Green"));
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    // CR 608.2d: Urborg's "target creature loses first strike or swampwalk"
    // surfaces a two-option `ChoiceType::Keyword` prompt. Each option label
    // comes from `Keyword`'s `Display` impl (typed match — no string concat
    // over Debug names).
    #[test]
    fn choose_keyword_offers_typed_keyword_labels() {
        use crate::types::keywords::Keyword;
        let mut state = GameState::new_two_player(42);
        let ability = make_choose_ability(ChoiceType::Keyword {
            options: vec![Keyword::FirstStrike, Keyword::Landwalk("Swamp".to_string())],
            count: 1,
        });
        let mut events = Vec::new();
        resolve(&mut state, &ability, &mut events).unwrap();
        match &state.waiting_for {
            WaitingFor::NamedChoice { options, .. } => {
                assert_eq!(options.len(), 2);
                assert!(options.iter().any(|i: &String| i == "First Strike"));
                assert!(options.iter().any(|i: &String| i == "Swampwalk"));
            }
            other => panic!("Expected NamedChoice, got {:?}", other),
        }
    }

    /// CR 608.2d (override) + CR 109.4: a random `Choose(Player)` binds a player
    /// into the ability's `chosen_players` (so a dependent `ChosenPlayer`-scoped
    /// sub sees it) without raising the interactive `NamedChoice` prompt.
    #[test]
    fn resolve_random_in_chain_binds_player_without_prompting() {
        let mut state = GameState::new_two_player(42);
        let mut ability = ResolvedAbility::new(
            Effect::Choose {
                chooser: crate::types::ability::ControllerRef::You,
                choice_type: ChoiceType::player(),
                persist: false,
                selection: TargetSelectionMode::Random,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        );
        let mut events = Vec::new();

        let handled = resolve_random_in_chain(&mut state, &mut ability, &mut events);
        assert!(handled, "random Choose must be handled inline");
        assert!(
            !matches!(state.waiting_for, WaitingFor::NamedChoice { .. }),
            "random selection must not raise an interactive prompt"
        );
        assert_eq!(
            ability.chosen_players.len(),
            1,
            "the game-selected player is bound into chosen_players"
        );
        assert!(state.last_named_choice.is_some());
    }

    /// V2.5a (CR 608.2c + CR 608.2d): the option authority reads the
    /// ability's reference set, not its anaphor binding. A prior choice held
    /// only in `prior_player_choices` is excluded for
    /// `DistinctFromPriorChoices` and offered for `Independent`; a player held
    /// only in `chosen_players` (the current Choose's anaphor binding) is not a
    /// prior choice and stays offered.
    #[test]
    fn distinct_choice_reads_the_reference_set_not_the_anaphor_binding() {
        use crate::types::format::FormatConfig;
        let offered = |ability: &ResolvedAbility| {
            let mut state = GameState::new(FormatConfig::standard(), 4, 42);
            let mut events = Vec::new();
            resolve(&mut state, ability, &mut events).unwrap();
            match state.waiting_for {
                WaitingFor::NamedChoice { options, .. } => options,
                other => panic!("Expected NamedChoice, got {other:?}"),
            }
        };

        let mut distinct = make_choose_ability(ChoiceType::opponent_distinct_from_prior());
        distinct.context.prior_player_choices = vec![PlayerId(1)];
        assert_eq!(offered(&distinct), ["2", "3"]);

        let mut independent = make_choose_ability(ChoiceType::opponent());
        independent.context.prior_player_choices = vec![PlayerId(1)];
        assert_eq!(offered(&independent), ["1", "2", "3"]);

        let mut bound_only = make_choose_ability(ChoiceType::opponent_distinct_from_prior());
        bound_only.chosen_players = vec![PlayerId(1)];
        assert_eq!(
            offered(&bound_only),
            ["1", "2", "3"],
            "the anaphor binding is not the reference set"
        );
    }

    /// V2.5b (unit): the random answer site records the game-selected player
    /// into the reference set of the resolving ability and its sub-ability,
    /// alongside the anaphor binding.
    #[test]
    fn random_player_choice_records_into_the_reference_set() {
        let mut state = GameState::new_two_player(42);
        let mut ability = ResolvedAbility::new(
            Effect::Choose {
                choice_type: ChoiceType::player_distinct_from_prior(),
                persist: false,
                selection: TargetSelectionMode::Random,
                chooser: crate::types::ability::ControllerRef::You,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        )
        .sub_ability(ResolvedAbility::new(
            Effect::Draw {
                count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                target: crate::types::ability::TargetFilter::Controller,
            },
            vec![],
            ObjectId(100),
            PlayerId(0),
        ));
        let mut events = Vec::new();

        assert!(resolve_random_in_chain(
            &mut state,
            &mut ability,
            &mut events
        ));
        assert_eq!(ability.chosen_players.len(), 1, "the pick is bound");
        let pick = ability.chosen_players[0];
        assert!(
            [PlayerId(0), PlayerId(1)].contains(&pick),
            "the pick is a legal option"
        );
        assert_eq!(ability.context.prior_player_choices, vec![pick]);
        assert_eq!(
            ability
                .sub_ability
                .as_ref()
                .expect("sub")
                .context
                .prior_player_choices,
            vec![pick]
        );
    }

    /// V3a.8 (unit; CR 608.2c + CR 608.2d): the random answer site records
    /// through the one recording authority — with a per-object member bound,
    /// the game-selected player is recorded for that member on the ability and
    /// its sub, and the binding is consumed; without one, only the reference
    /// set grows. (A repeated random choice resolves once, before the repeat
    /// loop, so this site is never reached once per member at runtime — a
    /// disclosed residual.)
    #[test]
    fn random_player_choice_records_the_bound_member_assignment() {
        use crate::types::ability::ObjectPlayerAssignment;
        let random_choose = || {
            ResolvedAbility::new(
                Effect::Choose {
                    choice_type: ChoiceType::opponent_distinct_from_prior(),
                    persist: false,
                    selection: TargetSelectionMode::Random,
                    chooser: crate::types::ability::ControllerRef::You,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            )
            .sub_ability(ResolvedAbility::new(
                Effect::Draw {
                    count: crate::types::ability::QuantityExpr::Fixed { value: 1 },
                    target: crate::types::ability::TargetFilter::Controller,
                },
                vec![],
                ObjectId(100),
                PlayerId(0),
            ))
        };
        let member = ObjectId(9);
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 4, 42);
        let mut ability = random_choose();
        ability.bind_pending_choice_member(member);
        let mut events = Vec::new();
        assert!(resolve_random_in_chain(
            &mut state,
            &mut ability,
            &mut events
        ));
        let pick = *ability.chosen_players.first().expect("the pick is bound");
        assert!(
            [PlayerId(1), PlayerId(2), PlayerId(3)].contains(&pick),
            "the pick is a legal option"
        );
        let sub = ability.sub_ability.as_ref().expect("sub");
        for context in [&ability.context, &sub.context] {
            assert_eq!(
                context.object_player_assignment,
                [ObjectPlayerAssignment {
                    object: member,
                    player: pick
                }]
            );
            assert_eq!(
                context.pending_choice_member, None,
                "the binding is consumed"
            );
            assert_eq!(context.prior_player_choices, [pick]);
        }

        // Sibling: no member bound — only the reference set grows.
        let mut state = GameState::new(crate::types::format::FormatConfig::standard(), 4, 42);
        let mut unbound = random_choose();
        assert!(resolve_random_in_chain(
            &mut state,
            &mut unbound,
            &mut events
        ));
        let pick = *unbound.chosen_players.first().expect("the pick is bound");
        assert!(unbound.context.object_player_assignment.is_empty());
        assert_eq!(unbound.context.prior_player_choices, [pick]);
    }

    /// V3a.9c (N1): the holder selection the repeat driver binds through and
    /// the answer site records through reads only the stack top, and only an
    /// owned frame — an owned continuation on top, an owned repeat template
    /// on top, never a frame below a non-owned top.
    #[test]
    fn player_choice_holder_is_the_owned_stack_top_only() {
        use crate::types::game_state::{PendingContinuation, PendingRepeatIteration};
        let ability = |source: u64, index: usize| {
            let mut ability = ResolvedAbility::new(
                Effect::Choose {
                    choice_type: ChoiceType::opponent(),
                    persist: false,
                    selection: TargetSelectionMode::Chosen,
                    chooser: crate::types::ability::ControllerRef::You,
                },
                vec![],
                ObjectId(source),
                PlayerId(0),
            );
            ability.ability_index = Some(index);
            ability
        };
        let owner = ability(100, 0);
        let owns = |holder: &ResolvedAbility| holder.shares_resolution_owner(&owner);
        let repeat = |template: ResolvedAbility| PendingRepeatIteration {
            ability: Box::new(template),
            tracked_members: vec![],
            iterated_counter_kinds: vec![],
            next_iteration: 1,
            total_iterations: 2,
            order_fixed: None,
            staged_copies: None,
            spell_copy_sources: Default::default(),
            spell_copy_base_counts: None,
            created_tokens: None,
        };
        let held = |holder: Option<PlayerChoiceHolder<'_>>| match holder {
            Some(PlayerChoiceHolder::Continuation(chain)) => {
                Some(("continuation", chain.source_id, chain.ability_index))
            }
            Some(PlayerChoiceHolder::RepeatTemplate(template)) => {
                Some(("repeat", template.source_id, template.ability_index))
            }
            None => None,
        };

        let mut state = GameState::new_two_player(42);
        assert!(held(player_choice_holder_mut(&mut state, owns)).is_none());

        // (a) An owned continuation on top of an owned repeat frame.
        state.push_repeat_for(repeat(ability(100, 0)));
        let pending = PendingContinuation::new(Box::new(ability(100, 0)), &state);
        state.park_ability_continuation(pending);
        assert_eq!(
            held(player_choice_holder_mut(&mut state, owns)),
            Some(("continuation", ObjectId(100), Some(0)))
        );
        player_choice_holder_mut(&mut state, owns)
            .expect("owned continuation")
            .ability_mut()
            .bind_pending_choice_member(ObjectId(7));
        assert_eq!(
            state
                .active_ability_continuation()
                .expect("continuation")
                .chain
                .context
                .pending_choice_member,
            Some(ObjectId(7)),
            "binding through the holder reaches that frame"
        );

        // (b) An owned repeat frame on top of an owned continuation.
        let mut state = GameState::new_two_player(42);
        let pending = PendingContinuation::new(Box::new(ability(100, 0)), &state);
        state.park_ability_continuation(pending);
        state.push_repeat_for(repeat(ability(100, 0)));
        assert_eq!(
            held(player_choice_holder_mut(&mut state, owns)),
            Some(("repeat", ObjectId(100), Some(0)))
        );
        player_choice_holder_mut(&mut state, owns)
            .expect("owned repeat template")
            .ability_mut()
            .bind_pending_choice_member(ObjectId(8));
        assert_eq!(
            state
                .active_repeat_for()
                .expect("repeat")
                .ability
                .context
                .pending_choice_member,
            Some(ObjectId(8))
        );

        // (c) A non-owned top frame above an owned frame selects nothing.
        let mut state = GameState::new_two_player(42);
        state.push_repeat_for(repeat(ability(100, 0)));
        let foreign = PendingContinuation::new(Box::new(ability(200, 0)), &state);
        state.park_ability_continuation(foreign);
        assert!(held(player_choice_holder_mut(&mut state, owns)).is_none());
        let mut state = GameState::new_two_player(42);
        let pending = PendingContinuation::new(Box::new(ability(100, 0)), &state);
        state.park_ability_continuation(pending);
        state.push_repeat_for(repeat(ability(100, 1)));
        assert!(
            held(player_choice_holder_mut(&mut state, owns)).is_none(),
            "a different ability of the same source is not the owner"
        );
    }

    #[test]
    fn resolve_random_singleton_card_type_persists_without_prompting() {
        let mut state = GameState::new_two_player(42);
        let source_id = ObjectId(100);
        state.objects.insert(
            source_id,
            crate::game::game_object::GameObject::new(
                source_id,
                crate::types::identifiers::CardId(100),
                PlayerId(0),
                "Source".to_string(),
                crate::types::zones::Zone::Battlefield,
            ),
        );
        let ability = ResolvedAbility::new(
            Effect::Choose {
                chooser: crate::types::ability::ControllerRef::You,
                choice_type: ChoiceType::card_type_from(vec![CoreType::Artifact]),
                persist: true,
                selection: TargetSelectionMode::Random,
            },
            vec![],
            source_id,
            PlayerId(0),
        );
        let mut events = Vec::new();

        crate::game::effects::resolve_ability_chain(&mut state, &ability, &mut events, 0)
            .expect("random singleton choice resolves through the production chain");
        assert!(
            events.iter().any(|event| {
                matches!(
                    event,
                    GameEvent::EffectResolved {
                        kind: EffectKind::Choose,
                        source_id: event_source,
                        ..
                    } if *event_source == source_id
                )
            }),
            "the production resolver must publish the choice resolution"
        );
        assert!(
            !matches!(state.waiting_for, WaitingFor::NamedChoice { .. }),
            "random selection must never request a named choice"
        );
        assert_eq!(
            state.objects[&source_id].chosen_card_type(),
            Some(CoreType::Artifact)
        );
    }

    #[test]
    fn random_card_type_answer_binds_the_marked_instruction() {
        let mut state = GameState::new_two_player(42);
        // Season of Gathering is the nearest printed card. This synthetic random
        // answer exercises only the binder.
        let mut chooser = make_choose_ability(ChoiceType::card_type_from(vec![CoreType::Artifact]));
        let Effect::Choose {
            selection, persist, ..
        } = &mut chooser.effect
        else {
            panic!("expected the named chooser");
        };
        *selection = TargetSelectionMode::Random;
        *persist = false;
        let mut consumer =
            ResolvedAbility::new(Effect::NoOp, vec![], chooser.source_id, chooser.controller);
        consumer.instruction_card_type = Some(Default::default());
        chooser.sub_ability = Some(Box::new(consumer));

        assert!(resolve_random_in_chain(
            &mut state,
            &mut chooser,
            &mut Vec::new()
        ));
        assert_eq!(
            chooser
                .sub_ability
                .unwrap()
                .instruction_card_type
                .unwrap()
                .answer,
            Some(CoreType::Artifact),
        );
    }

    #[test]
    fn resolve_random_in_chain_ignores_non_random() {
        // Building-block regression: a Chosen Choose is left to the interactive
        // `resolve` path (returns false; raises nothing here).
        let mut state = GameState::new_two_player(42);
        let mut ability = make_choose_ability(ChoiceType::player());
        let mut events = Vec::new();
        assert!(!resolve_random_in_chain(
            &mut state,
            &mut ability,
            &mut events
        ));
    }

    /// V10 (matthewevans regression for PR #4638) — CR 608.2d + CR 613.1f: A
    /// source that makes a REPEATED single-keyword choice over time (Angelic
    /// Skirmisher: "At the beginning of each combat, choose first strike,
    /// vigilance, or lifelink. Creatures you control gain that ability until end
    /// of turn") must REPLACE its stored keyword answer each time it chooses, not
    /// accumulate. This drives the PRODUCTION `ChooseOption` / `bind_named_choice`
    /// path (no manual `chosen_attributes` seed): the real parsed choose+grant
    /// chain, re-hosted as an activated ability, is fired twice.
    ///
    /// Choose First Strike (grant applies), then on a later activation choose
    /// Lifelink, and assert the granted set is the CURRENT choice ONLY — Lifelink
    /// granted, First Strike NO LONGER granted. Without the keyword-clear in
    /// `bind_named_choice`, both historical `ChosenAttribute::Keyword` entries
    /// survive and the `AddChosenKeyword` plural read grants First Strike AND
    /// Lifelink — exactly the regression this guards (revert the `.retain(..)` in
    /// `bind_named_choice` and the final `!has_kw(FirstStrike)` assert fails).
    #[test]
    fn repeated_keyword_choice_replaces_prior_answer() {
        use crate::game::keywords::has_keyword;
        use crate::game::layers::evaluate_layers;
        use crate::game::scenario::{GameRunner, GameScenario};
        use crate::parser::oracle_trigger::parse_trigger_line;
        use crate::types::ability::AbilityKind;
        use crate::types::actions::GameAction;
        use crate::types::keywords::Keyword;
        use crate::types::phase::Phase;

        const P0: PlayerId = PlayerId(0);

        /// Re-evaluate layers and report whether `id` currently has `keyword`.
        fn has_kw(runner: &mut GameRunner, id: ObjectId, keyword: &Keyword) -> bool {
            runner.state_mut().layers_dirty.mark_full();
            evaluate_layers(runner.state_mut());
            has_keyword(&runner.state().objects[&id], keyword)
        }

        /// Activate `source`'s keyword-choice ability through the REAL pipeline and
        /// answer the surfaced `NamedChoice` with `keyword` via the production
        /// `GameAction::ChooseOption` handler (no manual `chosen_attributes` seed).
        fn drive_keyword_choice(runner: &mut GameRunner, source: ObjectId, keyword: &str) {
            runner
                .act(GameAction::ActivateAbility {
                    source_id: source,
                    ability_index: 0,
                    payment_mode: crate::types::game_state::CastPaymentMode::Auto,
                })
                .expect("activate the keyword-choice ability");
            runner.advance_until_stack_empty();

            let WaitingFor::NamedChoice { options, .. } = runner.state().waiting_for.clone() else {
                panic!(
                    "must pause on the keyword NamedChoice, got {}",
                    runner.waiting_for_kind()
                );
            };
            let choice = options
                .into_iter()
                .find(|o| o == keyword)
                .unwrap_or_else(|| panic!("expected a {keyword:?} keyword option"));

            runner
                .act(GameAction::ChooseOption { choice })
                .expect("answer the keyword choice");
            runner.advance_until_stack_empty();
        }

        // Parse Angelic Skirmisher's real "choose a keyword; creatures you control
        // gain that ability" chain, then re-host it as an ACTIVATED ability so the
        // test can drive the same choose+grant twice on demand without staging two
        // full combat phases. The choose/bind path exercised is identical.
        let trigger = parse_trigger_line(
            "At the beginning of each combat, choose first strike, vigilance, or \
             lifelink. Creatures you control gain that ability until end of turn.",
            "Angelic Skirmisher",
        );
        let mut activated = *trigger
            .execute
            .expect("Angelic Skirmisher trigger must have an execute chain");
        activated.kind = AbilityKind::Activated;

        let mut scenario = GameScenario::new();
        scenario.at_phase(Phase::PreCombatMain);

        let skirmisher = {
            let mut b = scenario.add_creature(P0, "Angelic Skirmisher", 4, 4);
            b.with_subtypes(vec!["Angel"]);
            b.with_ability_definition(activated);
            b.id()
        };
        let ally = scenario.add_creature(P0, "Footsoldier", 2, 2).id();

        let mut runner = scenario.build();

        // --- First activation: choose First Strike ---
        drive_keyword_choice(&mut runner, skirmisher, "First Strike");
        assert!(
            has_kw(&mut runner, ally, &Keyword::FirstStrike),
            "after choosing First Strike, the ally must have it"
        );
        assert!(
            !has_kw(&mut runner, ally, &Keyword::Lifelink),
            "Lifelink was never chosen yet"
        );

        // --- Second activation (a later combat): choose Lifelink ---
        drive_keyword_choice(&mut runner, skirmisher, "Lifelink");

        // The stored answer set must now be the CURRENT choice ONLY.
        let chosen = runner.state().objects[&skirmisher].chosen_keywords();
        assert_eq!(
            chosen,
            vec![&Keyword::Lifelink],
            "the second choice must REPLACE the first — only Lifelink stored, got {chosen:?}"
        );
        assert!(
            has_kw(&mut runner, ally, &Keyword::Lifelink),
            "after choosing Lifelink, the ally must have it"
        );
        assert!(
            !has_kw(&mut runner, ally, &Keyword::FirstStrike),
            "the FIRST choice (First Strike) must NO LONGER be granted — a keyword \
             choice represents the current answer set, not an accumulation"
        );
    }

    /// Create a bare battlefield object to receive a bound choice.
    #[cfg(test)]
    fn seed_source(state: &mut GameState) -> ObjectId {
        use crate::types::identifiers::CardId;
        crate::game::zones::create_object(
            state,
            CardId(state.next_object_id),
            PlayerId(0),
            "Pramikon, Sky Rampart".to_string(),
            crate::types::zones::Zone::Battlefield,
        )
    }

    /// CR 607.2d: The {Left,Right} hijack fires ONLY for the exact 2-option
    /// {left,right} set. A Labeled prompt that merely INCLUDES "Left" among other
    /// options (["Left","Center","Right"]) is an ordinary anchor-word Label, not
    /// a direction — it must persist as a `Label` and `chosen_direction()` stays
    /// `None`. Revert the `options.len() == 2` guard → this stores a Direction.
    #[test]
    fn labeled_three_options_including_left_stays_a_label() {
        use crate::types::ability::SeatDirection;

        let mut state = GameState::new_two_player(42);
        let src = seed_source(&mut state);
        let choice_type = ChoiceType::Labeled {
            options: vec!["Left".into(), "Center".into(), "Right".into()],
        };
        let mut source = exact_choice_source(&state, src);
        bind_named_choice(
            &mut state,
            &choice_type,
            "Left",
            Some(&mut source),
            None,
            None,
        );

        let obj = &state.objects[&src];
        assert_eq!(
            obj.chosen_direction(),
            None,
            "a 3-option labeled choice must NOT be hijacked into a Direction"
        );
        assert_eq!(
            obj.chosen_label(),
            Some("Left"),
            "it must persist as an ordinary anchor-word Label"
        );
        // Sanity: SeatDirection typing still recognises the token in isolation.
        assert_eq!(
            SeatDirection::from_choice_label("Left"),
            Some(SeatDirection::Left)
        );
    }

    /// CR 607.2d: The exact 2-option {left,right} set is hijacked into a typed
    /// `Direction` (case-insensitive), and NO `Label` is stored. Revert the
    /// hijack branch → this stores a `Label` and `chosen_direction()` is `None`.
    #[test]
    fn labeled_left_right_binds_direction_not_label() {
        use crate::types::ability::SeatDirection;

        let mut state = GameState::new_two_player(42);
        let src = seed_source(&mut state);
        let choice_type = ChoiceType::Labeled {
            options: vec!["Left".into(), "Right".into()],
        };
        // Lowercase answer proves case-insensitive typing via from_choice_label.
        let mut source = exact_choice_source(&state, src);
        bind_named_choice(
            &mut state,
            &choice_type,
            "left",
            Some(&mut source),
            None,
            None,
        );

        let obj = &state.objects[&src];
        assert_eq!(obj.chosen_direction(), Some(SeatDirection::Left));
        assert_eq!(
            obj.chosen_label(),
            None,
            "the directional choice must NOT also leave a Label"
        );
    }

    /// CR 607.2d "the last chosen direction": re-choosing Right after Left leaves
    /// exactly one `Direction(Right)` — the prior direction is cleared. Revert the
    /// Direction retain-clear → both directions accumulate and the count is 2.
    #[test]
    fn rechoosing_direction_replaces_prior() {
        use crate::types::ability::{ChosenAttribute, SeatDirection};

        let mut state = GameState::new_two_player(42);
        let src = seed_source(&mut state);
        let choice_type = ChoiceType::Labeled {
            options: vec!["Left".into(), "Right".into()],
        };
        let mut source = exact_choice_source(&state, src);
        bind_named_choice(
            &mut state,
            &choice_type,
            "Left",
            Some(&mut source),
            None,
            None,
        );
        bind_named_choice(
            &mut state,
            &choice_type,
            "Right",
            Some(&mut source),
            None,
            None,
        );

        let obj = &state.objects[&src];
        let directions: Vec<_> = obj
            .chosen_attributes
            .iter()
            .filter(|a| matches!(a, ChosenAttribute::Direction(_)))
            .collect();
        assert_eq!(
            directions.len(),
            1,
            "exactly one Direction must survive a re-choice, got {directions:?}"
        );
        assert_eq!(obj.chosen_direction(), Some(SeatDirection::Right));
    }
}
