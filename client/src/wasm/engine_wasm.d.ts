/* tslint:disable */
/* eslint-disable */

export interface DraftMatchOptions {
    session_min_deck_size?: number;
    accepted_registrations?: ReadonlyArray<unknown> | null;
}



/**
 * Immutable exact-JSON state owned by wasm-bindgen, not an authoritative restore.
 *
 * Optional baseline arguments consume their handles. Call `clone_handle` before
 * transferring a baseline if the caller needs to retain it.
 */
export class StateCodecHandle {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    /**
     * Cheaply share immutable state before transferring a baseline handle.
     */
    clone_handle(): StateCodecHandle;
    /**
     * Return the full SHA-256 digest of the retained JSON bytes as lowercase hex.
     */
    hash(): string;
    /**
     * Return the exact retained JSON value as text, including internal whitespace.
     */
    json(): string;
    /**
     * Return the exact retained JSON bytes, without parsing through JavaScript.
     */
    json_bytes(): Uint8Array;
    /**
     * Return the publication revision, if supplied, as a JavaScript bigint.
     */
    revision(): bigint | undefined;
    /**
     * Share immutable JSON with publication metadata, without changing its bytes or hash.
     * Revisions are supplied by the publisher, not inferred from JSON.
     */
    with_revision(revision: bigint): StateCodecHandle;
}

export function admitDeckPrintings(printings: any): any;

/**
 * Project controls from a counter removal prompt's public bounds and draft amounts.
 * An omitted `min_total` is zero.
 */
export function amountAssignmentControls(rows: any, max_total?: number | null, min_total?: number | null): any;

/**
 * Apply a seat mutation to a seat state, using the TLS card database for deck
 * resolution. Both arguments are JSON strings; returns `{ state, delta }` as
 * a JS object on success, or a JS error string on failure.
 */
export function apply_seat_mutation(state_json: string, mutation_json: string): any;

/**
 * The longest match structure `format` may be played as; the lobby offers Bo3 only when this is Bo3.
 */
export function bestOfThreeCeilingForFormat(format: any): any;

/**
 * Build the HTTP request for one LLM-driven AI decision.
 *
 * `endpoint_json` is the player's configured `LlmEndpointConfig`. `history_json`
 * is the engine-authored game log the caller has accumulated from prior
 * `ActionResult`s — engine data handed back for rendering, not a client
 * derivation.
 *
 * `settings_revision` numbers the requesting seat's own provider settings:
 * the AI controller advances it at every change the player makes to them,
 * the message-thread toggle included, and the seat's message thread is kept
 * only under the revision it was opened under
 * ([`phase_llm::LlmThreadMemory::observe_settings_revision`]). `wall_ms` and
 * `monotonic_ms` are the caller's wall clock (`Date.now()`) and monotonic
 * clock (`performance.now()`) as the request is built, which goes out no
 * earlier. A message thread expires after five idle minutes of real time,
 * counted from its last request, and the engine counts an idle time only
 * where both clocks agree on it ([`phase_llm::ClockReading`]).
 *
 * Returns `null` when the seat has no decision to make; throws only on a
 * malformed argument, which is a programming error rather than a runtime
 * outcome.
 */
export function buildLlmDecisionRequest(difficulty: string, player_id: number, endpoint_json: string, history_json: string, settings_revision: number, wall_ms: number, monotonic_ms: number): any;

/**
 * Build the connection-probe request for an endpoint.
 *
 * Stateless by design: a player configures a provider in Settings, usually
 * with no game running, and a test that required a live board would be
 * untestable exactly when it is most needed. The request is built in the shape
 * a real decision's first request takes (`phase_llm::build_probe_request`:
 * a message-thread create for a profile on threads), so a probe that succeeds
 * proves the endpoint, credential, model and request shape the game path will
 * use.
 */
export function buildLlmProbeRequest(endpoint_json: string): any;

/**
 * Build the bounded card corpus for parallel AI scoring workers. The live
 * main engine remains the only authority that owns the full card database.
 */
export function build_ai_card_subset(): string;

/**
 * `actor` withdraws their own open takeback request.
 */
export function cancel_takeback_js(actor: number): any;

/**
 * The canonical printed name of each of `names`, index-aligned, `null` where
 * `CardDatabase::canonical_name` has none. Errors if the card database is
 * not loaded.
 */
export function canonicalCardNames(names: any): any;

/**
 * Capture trusted bytes and the position they describe in one engine call.
 */
export function capture_local_checkpoint(expected_position?: string | null): any;

/**
 * Resource bounds on one deck list's printings sidecar, for the P2P host's guest
 * admission (`handleNewGuest` in `client/src/adapter/p2p-adapter.ts`). Takes the
 * guest deck's `printings` value as received. Decodes it with the one sidecar decoder
 * (which refuses more than `MAX_DECK_PRINTING_ENTRIES` elements of any shape) and applies
 * `validate_deck_printings_bounds`; throws the reason on abuse. Needs no card database.
 */
export function checkDeckPrintingsBounds(printings: any): void;

/**
 * Classify a deck's archetype (Aggro / Midrange / Control / Combo / Ramp) using
 * `phase_ai::DeckProfile::analyze`. The engine is the single authority for archetype
 * classification — the frontend must not compute this from card lists itself.
 *
 * Input: a flat list of card names (duplicates allowed — `resolve_player_deck_list`
 * groups them into DeckEntry counts). Unresolvable names are silently skipped.
 * Output: `{ archetype, confidence: "Pure" | "Hybrid", secondary? }`.
 */
export function classify_deck_js(names_js: any): any;

/**
 * Clear the game state without dropping the WASM instance or card database.
 *
 * Used by the singleton adapter to reset between game sessions. Any in-flight
 * AI computation that calls `with_state()` after this will return an error
 * immediately rather than running a full search on stale state.
 */
export function clear_game_state(): void;

/**
 * Discard the loaded replay (if any). Safe to call even when none is loaded.
 */
export function clear_replay_playback(): void;

/**
 * Returns available commander candidates in deck order.
 */
export function commanderCandidates(request: any, composition: any): any;

/**
 * CR 702.124: Of `candidates`, which can legally pair with `first_commander`
 * as a co-commander? Applies the full partner family (generic Partner, Partner
 * with [Name], Friends Forever, Character Select, Doctor's Companion, Choose a
 * Background) via the engine's single-authority `can_pair_commanders`. The
 * frontend must not re-derive partner-pairing rules — it filters its candidate
 * list through this. Returns an empty array if the database isn't loaded.
 *
 * `draft_set_codes` is every set whose draft boosters this deck's draft
 * CONTAINED, as an array — or `null`/`undefined`, which is read as the empty
 * array, i.e. constructed play. CR 903.13f(3)
 * conditions its partner grant on what the DRAFT contained, which is a session
 * property no pair of card names can express — so the caller supplies the set
 * codes and the ENGINE maps them to a grant. The client never learns which
 * sets grant what.
 *
 * A LIST rather than one code, because CR 903.13f(3) asks about containment: a
 * mixed draft that opened Commander Masters and other boosters contained
 * Commander Masters, and the grant is in force. The engine takes the union.
 *
 * It is a REQUIRED third parameter, and `JsValue` rather than
 * `Vec<String>`, on purpose: that matches this file's existing convention
 * for engine-typed arguments and makes a stale caller a compile error rather
 * than a silent `undefined`.
 */
export function commanderPartnerCandidates(first_commander: string, candidates: any, draft_set_codes: any): any;

/**
 * Returns legal Commander-family companion candidates from the main deck.
 */
export function companionCandidates(request: any): any;

/**
 * Create a default 2-player game state.
 */
export function create_initial_state(): any;

/**
 * Axis A: capture a lobby's live, fully-resolved `FormatConfig` as a saved
 * custom-format DEFINITION (`CustomFormatDef`), which the client persists
 * locally. Never produces an active config — `formatConfigForCustomRules`
 * below is the reverse direction, applied when a player later selects a saved
 * definition.
 *
 * Fallible, and the engine's own rejection message is surfaced verbatim: a
 * format whose `deck_loading.rs` behavior grants an auxiliary deck or
 * component keyed on the literal format (Planechase's shared planar deck,
 * Archenemy's scheme deck, Momir's game-start emblem) has no representation in
 * `StructuralRules` and would be silently lost, as would an already-`Custom`
 * source's own legality rules. An empty name is rejected too. The frontend
 * must not re-derive any of these conditions — it displays what the engine
 * says.
 */
export function customFormatFromLobbyConfig(name: string, format_config: any): any;

/**
 * CR 100.2a / CR 903.5b: The named card's per-card deck-construction copy-limit
 * override, or `null` when the default four-of / singleton limit applies.
 * Serialized as the `DeckCopyLimit` tagged union (`{"type":"Unlimited"}` or
 * `{"type":"UpTo","data":N}`); the frontend must switch on `.type`. The engine
 * is the single authority — the frontend never re-parses Oracle text.
 */
export function deckCopyLimit(name: string): any;

/**
 * Who supplies `format`'s deck; the lobby offers a pile choice only for `HostPile`.
 */
export function deckSupplyForFormat(format: any): any;

/**
 * Structural deck signals. Pure and stateless; reads `CARD_DB` without
 * touching `GAME_STATE`. Returns `null` (via serde) when the deck has no
 * commander or the card database is not loaded.
 */
export function deck_signals_for_deck(deck_js: any): any;

/**
 * Decode a guest seat's pattern and color using the shared deck codec.
 * Unsupported or malformed cosmetic payloads decode to null.
 */
export function decodeDeckSleeve(sleeve: any): any;

/**
 * Host the running Eye to Eye / Mouth to Mouth contest locally (single-player and
 * P2P-host engines have no server to stamp time). The JS driver passes its own
 * monotonic `now_ms` (`performance.now()`), the seats that are AI, and any clicks it
 * collected since the last call — each stamped with its own `at_ms`. Clicks are
 * applied in order, then the clock is advanced to `now_ms`, exactly as the server
 * does; the engine's state machine decides everything.
 *
 * A contest's real-time result cannot be replayed from a recorded action list, so
 * the first drive call invalidates an in-progress replay recording (the same
 * treatment debug actions get).
 */
export function drive_contest_js(now_ms: number, ai_players: Uint8Array, away_players: Uint8Array, clicks: any): any;

/**
 * Classify stored checkpoints from the resumed game's own persistence key.
 */
export function eligible_local_checkpoints(checkpoints: any): any;

/**
 * Estimates a Commander deck's bracket and reconciles an optional declared
 * tier without touching `GAME_STATE`. Reads `CARD_DB` for bracket signals.
 * Returns `null` (via serde) when the deck has no commander or the card
 * database is not loaded.
 */
export function estimate_bracket_for_deck(request_js: any): any;

/**
 * Always-definite deck/format gate for callers that ENFORCE rather than hint.
 *
 * Returns `{ compatible: boolean, reasons: string[] }` — never a tri-state.
 * Backed by `evaluate_deck_format_gate`, a thin wrapper over the same
 * authoritative `validate_deck_for_format` the real game-creation boundary
 * runs, so a host's admission decision cannot disagree with the engine's own.
 *
 * Its one intended caller is the P2P host's per-guest deck check
 * (`validateGuestDeck` in `client/src/adapter/p2p-adapter.ts`), which kicks a
 * guest whose deck is illegal for the room's format. UI-hint callers must keep
 * using `evaluate_deck_compatibility_js`: that one deliberately answers "no
 * opinion" (`selected_format_compatible: null`) for a Custom format — every
 * request crossing this WASM boundary carries only a bare `GameFormat` tag
 * (Wire-Inertness Invariant, `types::format::SelectedFormat`), which can never
 * resolve real rules even though Phase 1d wired a real evaluator
 * (`evaluate_custom_format`) for a trusted, already-`Resolved` config — which
 * is the honest answer for a legality chip and an unacceptable one for a kick.
 */
export function evaluateDeckFormatGate(request: any): any;

/**
 * Evaluate deck compatibility and format legality using the loaded card database.
 * Returns strict Standard/Commander checks, BO3 readiness, and selected-format compatibility.
 */
export function evaluate_deck_compatibility_js(request: any): any;

/**
 * Export the current game state as a JSON string.
 * Used by the engine worker to transfer state to AI workers for root parallelism.
 */
export function export_game_state_json(): string;

/**
 * Serialize the current game's replay recording to a JSON string — the
 * format `load_replay_for_playback` reads back. Errors if no game has been
 * initialized in this worker (or the recording was invalidated by undo).
 */
export function export_replay_log(): string;

/**
 * The single authoritative `CustomFormatRules -> FormatConfig` resolver,
 * exposed for the lobby's "select a saved custom format" action.
 * `FormatConfig::for_custom_rules` itself is total and infallible: a
 * `CustomFormatRules` carries every structural field the config needs, so
 * there is no unresolvable input. This wrapper is fallible anyway — beyond
 * deserializing the JS payload, it also bounds the resolved config's
 * `starting_life` (CR 704.5a / CR 810.8c playability floor, and the engine's
 * `MAX_STARTING_LIFE` overflow-safety ceiling) via
 * `validate_starting_life_bounds`. `custom_rules` is user-editable
 * localStorage data, so this bound fails early with a readable lobby-level
 * message rather than a raw `FormatConfig::deserialize` error at game
 * start. It is defense in depth, not the sole check: `FormatConfig`'s own
 * `Deserialize` (see below) remains the closing gate regardless.
 *
 * The frontend must call this rather than assembling a `FormatConfig` from the
 * saved rules itself. `FormatConfig`'s own `Deserialize` re-derives the config
 * with this exact function and demands equality, so any hand-built config
 * would be rejected at the next boundary it crossed.
 */
export function formatConfigForCustomRules(custom_rules: any): any;

/**
 * Convert an LLM completion into an authority-bound proposal.
 *
 * Mirrors `get_ai_action_proposal_from_scores`: the model's reply is an
 * untrusted hint, so a fresh contract is derived from the live state and the
 * selected action is admitted only if that contract contains it. There is
 * intentionally no endpoint by which model text becomes a `GameAction` without
 * this check.
 *
 * `thread_turn` is the `threadTurn` the request was built with
 * ([`build_llm_decision_request`]), absent for a self-contained request.
 * `wall_ms` and `monotonic_ms` are the same two clocks as the reply arrived.
 * The API read the request no later, so a thread the reply reports lost is
 * judged by how long it had idled by then, whatever the clocks read when the
 * request was built: a sleep since the thread's last request is counted, or
 * leaves the two clocks apart, which reads as a thread that may have
 * expired.
 */
export function getAiActionProposalFromLlmResponse(player_id: number, fingerprint: string, thread_turn: number | null | undefined, provider_label: string, status: number, response_body: string, wall_ms: number, monotonic_ms: number): any;

/**
 * Returns the engine-authored default AI rung for every Commander bracket.
 */
export function getBracketDifficultyTable(): any;

/**
 * Return the authoritative list of selectable Horde challenge decks as a typed
 * array. The Horde deck picker renders this directly, so adding a new challenge
 * deck is a single engine-side change — the client never maintains a mirrored
 * deck list. Each entry bundles the deck's `HordeRuleset`, so the client can
 * build the complete `FormatConfig` for the picked deck without a second call.
 */
export function getChallengeDeckRegistry(): any;

/**
 * Return the authoritative list of user-selectable formats as a typed array.
 * The frontend treats this as the single source of truth for rendering
 * format pickers, badges, and default configs — no hand-maintained mirrors.
 */
export function getFormatRegistry(): any;

/**
 * Mint an opaque, authority-bound proposal for the AI's next action.
 *
 * Callers must submit it through [`submit_ai_action_proposal`]. The registry
 * is local to this live WASM instance and is cleared
 * on every successful state mutation, restore, resume, reset, and new game.
 */
export function get_ai_action_proposal(difficulty: string, player_id: number): any;

/**
 * Convert score-only worker output into an authority-bound proposal.
 *
 * The worker state may be old, from another game, or maliciously altered.
 * Consequently this endpoint always derives a new decision contract from the
 * main WASM state, discards every score whose action is not an exact member,
 * and only then mints an opaque proposal. There is intentionally no public
 * score-to-`GameAction` endpoint.
 */
export function get_ai_action_proposal_from_scores(scores_json: string, difficulty: string, player_id: number, rng_seed: bigint): any;

/**
 * Diagnostic counterpart of score-worker proposal rebinding. It preserves the
 * existing authority filter and selector; the returned receipt is local WASM
 * observability data bound to the same opaque token.
 */
export function get_ai_action_proposal_from_scores_with_diagnostics(scores_json: string, difficulty: string, player_id: number, rng_seed: bigint): any;

/**
 * Mint an ordinary opaque proposal together with a local-only diagnostic
 * receipt. The receipt is an observation of the minted capability, never an
 * additional action-selection API.
 */
export function get_ai_action_proposal_with_diagnostics(difficulty: string, player_id: number): any;

/**
 * Mint a proposal for the loop-recording key one of `seats` (the caller's AI seats) is due to
 * report, or `null` when none is.
 */
export function get_ai_loop_key_proposal(seats: Uint8Array): any;

/**
 * Score candidates inside an isolated AI worker. These are plain,
 * serializable hints rather than capabilities: they cannot cross the action
 * boundary until the live main engine reissues an exact proposal.
 */
export function get_ai_scored_candidates(difficulty: string, player_id: number, rng_seed: bigint): any;

/**
 * Mint a proposal using the existing tactical floor without entering
 * rollout search. This is the engine-owned escape for a timed-out optional
 * scorer; it still issues and validates the current decision contract.
 */
export function get_ai_tactical_action_proposal(difficulty: string, player_id: number): any;

/**
 * Diagnostic counterpart of [`get_ai_tactical_action_proposal`].
 */
export function get_ai_tactical_action_proposal_with_diagnostics(difficulty: string, player_id: number): any;

/**
 * Look up a card face by name from the loaded card database.
 * Returns the serialized `CardFace` (keywords, abilities, triggers, static_abilities,
 * replacements, card_type, oracle_text, etc.) or null if not found.
 * Used by the deck builder to display engine-parsed ability data.
 */
export function get_card_face_data(name: string): any;

/**
 * Returns the hierarchical parse tree for a card face, with per-item support status.
 * Each `ParsedItem` contains category, label, source_text, supported (bool), details
 * (key-value pairs), and recursive children (sub-abilities, modal modes, costs).
 * Returns null if the card database is not loaded or the card is not found.
 */
export function get_card_parse_details(name: string): any;

/**
 * Returns the official WotC rulings for a card as a JS array of `{date, text}`
 * objects. Returns an empty array if the card is not found, the database is
 * not loaded, or the card has no rulings (back faces of multi-face cards
 * inherit empty rulings — they're deduped at export time to the front face).
 */
export function get_card_rulings(name: string): any;

/**
 * Variant of `get_game_state` that takes the viewer seat as an argument.
 * Runs the viewer filter first (hides opponent hand/library per standard
 * multiplayer redaction), then wraps the result in the same
 * `ClientGameStateRef` envelope `get_game_state` returns.
 */
export function get_filtered_game_state(viewer: number): any;

/**
 * Get the current game state as a `ClientGameState` wire envelope
 * (`{ state, derived }`). The `derived` block holds engine-authored
 * presentation projections — commander-damage grouping, etc. — so the
 * frontend never computes game logic. Derivation happens just-in-time per
 * call and does not mutate `GameState`. See
 * `engine::game::derived_views::ClientGameStateRef`.
 */
export function get_game_state(): any;

/**
 * Viewer-scoped legal actions. Returns the same shape as `get_legal_actions_js`
 * but empty when the viewer is not the player currently expected to act. Used
 * by the P2P host to broadcast per-guest legal-action payloads without leaking
 * game logic into the transport adapter.
 */
export function get_legal_actions_for_viewer_js(player_id: number): any;

/**
 * Get the legal actions, auto-pass recommendation, spell costs, and the CR 118.3
 * "can't pay this cost right now" read-out for the current game state.
 * Returns `{ actions: GameAction[], autoPassRecommended: boolean, spellCosts: Record<string, ManaCost>,
 * activationBlockReasons: Record<string, AbilityBlockEntry[]> }`.
 */
export function get_legal_actions_js(): any;

/**
 * Current stack pressure bucket for animation pacing (Normal/Elevated/Rapid/Instant).
 * Not a rules concept — presentation policy owned by the engine for consistency
 * across browser/desktop/server consumers. Returned as a string to avoid
 * tsify enum-sharing overhead; frontend maps the string to a multiplier.
 */
export function get_stack_pressure(): any;

export function get_viewer_snapshot_js(player_id: number): any;

/**
 * Combined viewer projection and event slice for one engine transition.
 * Unlike the legacy state-only endpoint, this path validates the viewer id
 * before narrowing it to the engine's representable PlayerId domain.
 */
export function get_viewer_transition_snapshot_js(player_id: number, events: any): any;

/**
 * Whether the current game has an in-progress replay recording. `false`
 * before any game has started, or after the recording was invalidated by
 * undo/restore (see `restore_game_state`).
 */
export function has_replay_recording(): boolean;

/**
 * Horde Magic pregame seating for a lobby: the roster size, its survivor
 * floor, the seats a hosted lobby reserves as AI, and — given the current
 * layout (`is_ai[i]` is true iff seat `i` is AI-piloted) — the seats the
 * start path would designate as the Horde. `null` for non-Horde formats.
 *
 * Stateless: the lobby asks before any game exists. The engine is the
 * single authority for the Horde seating rule; the frontend only renders
 * what this reports.
 */
export function hordeSeatingForFormat(format_config: any, is_ai: any): any;

/**
 * Restore user-provided saved state after checking retained printing finishes.
 */
export function import_game_state(json_str: string): void;

/**
 * Infers a commander from counted main-deck rows.
 */
export function inferCommander(main: any, selected_format?: string | null): any;

/**
 * Initialize panic hook for better error messages in WASM.
 * Called automatically on first use — safe to call multiple times.
 *
 * We install our own hook (composing with `console_error_panic_hook`'s
 * console output) so panics are *both* logged to devtools and captured
 * for later retrieval. With `panic = 'abort'`, the hook runs before the
 * WASM trap, so a thread-local written here is readable from the next JS
 * call into the module.
 */
export function init_panic_hook(): void;

/**
 * Initialize the match of an ACCEPTED draft (CR 100.2b): the only entry that
 * confers a draft session's minimum deck size on a Limited or Commander Draft game. The generic
 * initializers take no minimum at all, so an ordinary launch cannot grant
 * itself the session's deck-size authority; the declared format config must
 * still validate as an ordinary game, and `FormatConfig::
 * with_draft_session_minimum` admits Limited and Commander Draft only.
 */
export function initialize_draft_match_game(deck_data: any, seed: number | null | undefined, format_config_js: any, match_config_js: any, player_count: number | null | undefined, first_player: number | null | undefined, options: DraftMatchOptions): any;

/**
 * The multiplayer-host sibling of [`initialize_draft_match_game`]: starts an
 * accepted draft's P2P match and claims the engine for the host session in the
 * same call.
 */
export function initialize_draft_match_host_game(deck_data: any, seed: number | null | undefined, format_config_js: any, match_config_js: any, player_count: number | null | undefined, first_player: number | null | undefined, options: DraftMatchOptions): any;

/**
 * Initialize a new game for local (single-player / AI) play.
 * Accepts deck_data as a DeckList (name-only) or null/undefined for empty libraries.
 * format_config_js: optional FormatConfig JSON — defaults to Standard if null/undefined.
 * match_config_js: optional MatchConfig JSON — defaults to BO1 if null/undefined; an
 * undecodable one is refused with `{error, reasons}`.
 * player_count: number of players — defaults to 2 if not provided.
 * first_player: 0 = human plays first (CR 103.1), 1 = opponent plays first, None = random.
 * Names are resolved against the card database loaded via load_card_database().
 * Returns the initial ActionResult (events + waiting_for).
 *
 * Refuses with an `engine_occupied` envelope when a multiplayer host session
 * holds this engine — on a memory-constrained device that host shares this
 * very worker, and overwriting its game would destroy the authoritative state
 * its guests are playing against.
 */
export function initialize_game(deck_data: any, seed: number | null | undefined, format_config_js: any, match_config_js: any, player_count?: number | null, first_player?: number | null): any;

/**
 * Initialize a new game *and* claim this engine for a multiplayer host
 * session, in one call.
 *
 * Same parameters and same return envelope as `initialize_game`. The P2P host
 * uses this instead, for two reasons that only a single call can satisfy:
 *
 * 1. **Refuses an occupied engine.** A hosted game must never start on top of
 *    a live local game. A client-side probe followed by an install is two
 *    round-trips with a window between them; this guard runs inside the same
 *    synchronous worker task as the install, so nothing can interleave.
 * 2. **Atomic multiplayer-flag claim.** The flag is set on the line after the
 *    state install (see `claim_engine_for`), so there is no window where a
 *    stray `restore_game_state` (undo) would be accepted, and no window where
 *    a failed init leaves the flag set on an engine it never took. Mirrors
 *    `resume_multiplayer_host_state`, the resume-side sibling of this call.
 *
 * The last argument remains positional for older clients. All ordinary host
 * starts admit fresh deck printings regardless of its value.
 */
export function initialize_multiplayer_host_game(deck_data: any, seed: number | null | undefined, format_config_js: any, match_config_js: any, player_count?: number | null, first_player?: number | null, _retained_deck_printings?: boolean | null): any;

/**
 * Whether the named card can serve as this format's command-zone leader.
 * Reads the engine's MTGJSON-derived `CardFace` leadership fields and
 * format-specific deck-validation predicates.
 */
export function isCardCommanderEligibleForFormat(name: string, format: any): boolean;

/**
 * CR 702.139a: Whether the named card has the Companion keyword ability.
 */
export function isCardCompanion(name: string): boolean;

/**
 * CR 903.3: Whether the named card can serve as a commander
 * (legendary creature, legendary background, or "can be your commander").
 * Returns false if the card database isn't loaded or the card isn't found.
 */
export function is_card_commander_eligible(name: string): boolean;

/**
 * Whether the local mutation pipeline keeps the checkpoint it took before
 * `action`: the engine's [`is_undo_step`]. Read on the same engine queue turn
 * as the action it classifies.
 */
export function is_local_undo_step(action: any): boolean;

/**
 * Read the multiplayer enforcement flag. Exposed primarily for tests and
 * adapters that need to defend their own paths (e.g., skip history pushes).
 */
export function is_multiplayer_mode(): boolean;

/**
 * Read-only preview of cast-time target slots for a currently castable spell.
 * Returns `[]` for uncastable, untargeted, or target-ambiguous casts.
 */
export function legal_targets_for_castable_js(object_id: number): any;

/**
 * Batch variant for hover/drag clients that need previews for many castable
 * cards. The engine flushes layers once and reuses that snapshot for every id.
 */
export function legal_targets_for_castables_js(object_ids: any): any;

/**
 * Returns the engine-typed catalog of debug-spawnable token presets,
 * loaded from `crates/phase-ast/data/known-tokens.toml`. Read by the debug UI
 * to populate the Create Token dropdown — frontend never derives this list.
 */
export function list_token_presets_js(): any;

/**
 * The engine-owned LLM provider catalog: vendors, default endpoints, and
 * suggested model ids for the settings UI. The display layer renders exactly
 * this rather than carrying a list of its own.
 */
export function llmProviderCatalog(): any;

/**
 * Load the card database from the bytes of card-data.json.
 * Must be called before initialize_game to enable name-based deck resolution.
 * The bytes become the database's backing text without a further copy, and each face is
 * typed on its first read. A malformed export throws `Failed to parse card database: …`,
 * naming the offending record's key; the previously loaded database stays installed.
 */
export function load_card_database(card_data: Uint8Array): number;

/**
 * Load the combo table (combo-table.json). Optional: with no table loaded the
 * estimator reports `ComboCoverage::Unmeasured` and no combo floor can fire.
 */
export function load_combo_table(json_str: string): number;

/**
 * Load a replay log (the JSON produced by `export_replay_log`) for
 * scrubbing/playback. Independent of the live `GAME_STATE` — does not
 * require, and does not affect, an active game. Uses the loaded `CARD_DB`
 * to resolve the recorded deck list when reconstructing the starting
 * state — and errors (rather than silently reconstructing empty
 * libraries) if the replay carries deck data but no card database is
 * loaded; see `ReplayError::MissingCardDatabase`. Returns the total number
 * of recorded actions; valid `replay_seek_js` targets are `0..=length`.
 */
export function load_replay_for_playback(json_str: string): number;

/**
 * Runtime checkpoint context for the browser-local adapter only.
 */
export function local_game_position(): any;

/**
 * CR 100.2a / CR 903.5b: How many copies of the named card a deck built under
 * `format_config` may legally contain across main deck, sideboard, and command
 * zone combined (CR 100.4a). Unlike `deckCopyLimit`, this is the *resolved*
 * ceiling — it already applies the basic-land exemption, the card's printed
 * override, and the format default, so the caller compares a count against it
 * directly.
 *
 * `format_config` is a full `FormatConfig` JSON object (as published by
 * `getFormatRegistry`'s `default_config`), not a bare `GameFormat` string: only
 * the config carries the resolved `default_deck_copy_limit` a custom format
 * declares.
 *
 * Serialized as the `DeckCopyLimit` tagged union (`{"type":"Unlimited"}` or
 * `{"type":"UpTo","data":N}`); switch on `.type`. Returns `{"type":"Unlimited"}`
 * when the card database isn't loaded, so a not-yet-hydrated frontend never
 * blocks a legal add.
 */
export function maxDeckCopies(name: string, format_config: any): any;

/**
 * The open takeback vote, or `null`, for replay to a reconnecting guest.
 */
export function pending_takeback_js(): any;

/**
 * Verify WASM integration works.
 */
export function ping(): string;

/**
 * Issue #5468: non-mutating dry-run of `action` for `actor`. Runs the action on
 * a throwaway clone (the live `GAME_STATE` is never touched) and returns the
 * PUBLIC deltas — life-total changes, public-zone object transitions, created
 * tokens, and objects that ceased to exist — a viewer could observe, for
 * hover-preview UX ("this kills that", "you take 4").
 *
 * Hidden-zone movements never leak: the diff is taken over
 * `filter_state_for_viewer` snapshots (so any identity the viewer can't see is
 * already redacted), AND a transition is surfaced only when at least one
 * endpoint is a public zone (see `engine::game::preview`), so a fully-hidden
 * hand↔library draw is elided even for the acting player's opponents. Returns
 * an error string when `action` is malformed or illegal in the current state.
 */
export function preview_action_js(actor: number, action: any): any;

/**
 * Preview one opaque interaction response without committing. A REFUSED declaration is a
 * successful outcome carrying `status: rejected` — never a transport error — so the caller
 * branches on the answer rather than on an error code.
 */
export function preview_interaction_js(actor: number, request: any): any;

/**
 * Non-mutating automatic spell-payment preview. The engine simulates the
 * exact, currently legal `CastSpell` action and returns the permanent ids that
 * produced mana before that spell was committed to the stack. It returns an
 * empty array when the cast needs another choice before payment can be final.
 */
export function preview_mana_payment_js(actor: number, action: any): any;

/**
 * Project an authoritative seat view from Rust so frontend transports do not
 * need to understand format topology details.
 */
export function project_seat_view(state_json: string): any;

/**
 * The loaded replay's header (format/match config, player count, seed,
 * deck data), or `null` if none is loaded. Lets the viewer show "vs. <deck>"
 * chrome without re-deriving it from the action sequence.
 */
export function replay_header_js(): any;

/**
 * Total number of recorded actions in the loaded replay, or `0` if none is loaded.
 */
export function replay_length_js(): number;

/**
 * Seek the loaded replay to `target` (clamped to the recording's length) and
 * return the reconstructed state at that point, wrapped the same way
 * `get_game_state` wraps the live state. Returns `Ok(null)` only when no
 * replay is loaded — a reconstruction desync (`ReplayError::Desync`, an
 * engine-version mismatch between recording and playback, not a rules
 * outcome) is a real failure and must not be silently swallowed into the
 * same null the caller uses for "nothing loaded"; it throws instead, like
 * every other fallible engine entry point that returns `Result<_, JsValue>`.
 */
export function replay_seek_js(target: number): any;

/**
 * `actor` asks to take back their own most recent action. Throws
 * `NOT_INITIALIZED` when no game is installed.
 */
export function request_takeback_js(actor: number, ai_players: Uint8Array): any;

export function resolveDeckPrintingFinishes(inputs: any): any;

/**
 * `actor` approves or declines the open takeback vote.
 */
export function respond_takeback_js(actor: number, approve: boolean, ai_players: Uint8Array): any;

/**
 * Restore the game state from a JSON string.
 * Uses serde_json which handles string-keyed maps (from localStorage round-trip)
 * correctly deserializing into HashMap<ObjectId, V>.
 *
 * Refuses when `MULTIPLAYER_MODE` is set — rewriting a single client's
 * state in a multiplayer session would diverge from the authoritative
 * game on the wire. Undo is a single-player affordance only.
 */
export function restore_game_state(json_str: string): void;

/**
 * The debug panel's restore of a turn-start checkpoint: [`undo_to_checkpoint`]
 * for one deliberate rewind to an earlier turn of the same game, which is not
 * fenced by the Undo window. A game that has ended is still not rewound.
 */
export function restore_turn_checkpoint(json_str: string, expected_scope: string): any;

/**
 * Resume a multiplayer host session from a persisted `GameState`.
 *
 * Called when a P2P host returns after a crash/reload and needs to restore
 * the authoritative game state from disk so returning guests (still in
 * their reconnect backoff) can re-bind to their seats. Mirrors
 * `server-core::GameSession::from_persisted` — the analogous pattern for
 * the WebSocket-server authority.
 *
 * Differs from `restore_game_state` in two load-bearing ways:
 *
 * 1. **Fresh RNG seed.** `restore_game_state` re-seeds from the SAVED
 *    `rng_seed` and fast-forwards to the saved `rng_word_pos`, so the
 *    restored game continues the very stream the snapshot was taken on —
 *    correct for undo, wrong for resume, where continued play must not
 *    re-draw the values the pre-save timeline already committed to. This
 *    function stamps a FRESH seed and resets `rng_word_pos` to 0 so the
 *    resumed host diverges instead.
 *
 *    It does NOT rewind to position 0: that was true only before issue
 *    #5466 taught the restore path to carry the offset, and it survives
 *    today just for snapshots written back then, which carry
 *    `rng_word_pos == 0`. Both the shared decode chokepoint
 *    (`PersistedGameState::into_game_state`) and `restore_game_state`'s
 *    own repeat call `rehydrate_rng`.
 * 2. **Atomic multiplayer-flag flip.** Sets `MULTIPLAYER_MODE` in the
 *    same call that loads state, so there's no window where a stray
 *    `restore_game_state` (undo) would be accepted on the resumed
 *    session.
 *
 * Refuses when the engine is already in use — this is a fresh-instance
 * entry point. Callers must clear any existing state first.
 */
export function resume_multiplayer_host_state(json_str: string): any;

/**
 * Explicitly drive any persisted stack automation after a successful restore.
 *
 * [`restore_game_state`] deliberately remains an undo/decode boundary: it
 * installs a playable snapshot but never manufactures a priority pass. This
 * separately-invoked transition is the only WASM owner allowed to ask the
 * engine to resume a saved `StackResolutionSession` or legacy Ready latch.
 * Its bounded engine-authored presentation describes the automated burst;
 * callers read the final game snapshot through the normal state exports.
 */
export function resume_restored_game_state(): any;

/**
 * Search the loaded card database. The engine is the single authority for the
 * rules data search filters on — format legality, set membership, card types,
 * mana value, and colors — so deck-builder search runs here, never as a
 * third-party API call. Returns `{ results, total }` (see `CardSearchResults`),
 * or an error if the database is not loaded or the query is malformed.
 */
export function search_cards_js(query: any): any;

export function selectAiPod(candidates_js: any, request_js: any): any;

/**
 * Request (or stop requesting) the "Show AI Hand" disclosure for the local
 * seat's `get_game_state` projection. The engine honors it only for a seat
 * with debug identity access; otherwise hands stay hidden.
 */
export function set_debug_hand_reveal(enabled: boolean): void;

/**
 * Set the multiplayer enforcement flag directly.
 *
 * Entering multiplayer is *not* done here: the engine claims the flag itself,
 * in the same call that installs the game (`initialize_multiplayer_host_game`,
 * `resume_multiplayer_host_state`), so no client can leave the flag and the
 * game it describes out of step. This entry point serves the release side —
 * `releaseHostSession` clears the flag when a host session ends, so the next
 * local game on a shared worker may undo again.
 */
export function set_multiplayer_mode(enabled: boolean): void;

/**
 * CR 100.4a: Returns the sideboard policy stored on a `FormatConfig` as a
 * tagged union: `{"type": "Forbidden"}`, `{"type": "Limited", "data": 15}`,
 * or `{"type": "Unlimited"}`.
 *
 * `format_config` is a full `FormatConfig` JSON object (as published by
 * `getFormatRegistry`'s `default_config`), not a bare `GameFormat` string: only
 * the config carries the resolved policy a custom format declares.
 *
 * The frontend must exhaustive-switch on `.type` — unit variants (`Forbidden`,
 * `Unlimited`) emit no `data` field under `#[serde(tag, content)]`.
 *
 * The engine is the single authority for format sideboard rules; the frontend
 * never hardcodes 15 or any other cap.
 */
export function sideboardPolicyForFormat(format_config: any): any;

/**
 * Returns the engine-authored Oathbreaker signature-spell selection policy.
 */
export function signatureSpellSelectionPolicy(request: any): any;

/**
 * Decode frame bytes into exact JSON, never through the engine's state decoder.
 *
 * FULL ignores every baseline. Passing a baseline consumes that handle; call
 * `clone_handle` before transfer to retain it. Malformed frames and DELTA
 * revision/hash mismatches return errors without changing retained clones.
 */
export function state_codec_decode(bytes: Uint8Array, baseline?: StateCodecHandle | null): StateCodecHandle;

/**
 * Encode exact JSON as FULL or, with a compatible revisioned baseline, DELTA.
 * Pass no baseline to force FULL for initial delivery or stream recovery.
 *
 * Passing a baseline consumes that handle; call `clone_handle` before transfer
 * to retain it. The state argument is borrowed and remains usable.
 */
export function state_codec_encode(state: StateCodecHandle, baseline?: StateCodecHandle | null): Uint8Array;

/**
 * Serialize the current game's engine-filtered viewer state, without changing it.
 *
 * A seat selects that player's projection; 255 selects the server's spectator
 * sentinel. An omitted viewer selects the engine's unseated public projection.
 * Returns an error when no game is initialized. No derived-view envelope is added.
 */
export function state_codec_for_viewer(viewer?: number | null): StateCodecHandle;

/**
 * Validate raw JSON bytes and retain their exact value span, not outer whitespace.
 *
 * This does not deserialize or validate an authoritative engine state.
 */
export function state_codec_from_json(bytes: Uint8Array): StateCodecHandle;

/**
 * Submit a game action on behalf of `actor` and return the ActionResult
 * (events + waiting_for).
 *
 * **Security contract:** `actor` must be the transport-authenticated
 * `PlayerId` of the caller — either the local human's seat (in local/AI
 * games) or the connection-authenticated seat (in P2P/WebSocket games).
 * It must *never* come from UI or wire payload data. The engine rejects any
 * action whose `actor` does not match `authorized_submitter(state)`, so
 * passing a spoofed value here will fail cleanly rather than silently
 * applying the action as another player.
 */
export function submit_action(actor: number, action: any): any;

/**
 * Submit an action selected from an engine-issued AI proposal.
 *
 * A stale or foreign proposal is a normal race outcome and is returned as a
 * tagged value. Rejected actions leave the proposal live for diagnostics or a
 * retry; only a successful apply invalidates the authority generation.
 */
export function submit_ai_action_proposal(token: string, actor: number, action: any): any;

/**
 * Submit one opaque, engine-authored interaction response. The browser never
 * materializes a `GameAction`; only a successful engine reducer result exposes
 * the exact action to the replay recorder.
 */
export function submit_interaction_js(actor: number, submission: any, at_ms?: number | null): any;

/**
 * Drain the last captured panic message (consuming it). Returns `null` when
 * no panic has been observed since the last drain. JS calls this after a
 * thrown `RuntimeError` to decide whether to surface the modal as a real
 * engine crash (with the panic text + report link) or a transient
 * state-loss (the legacy reload prompt).
 */
export function take_last_panic_message(): string | undefined;

/**
 * Undo: put a checkpoint back over the installed game, unless that game has
 * ended or has since crossed an irreversible boundary (the checkpoint's Undo
 * window is no longer the game's). Admission is the engine's `admit_rewind`, the rule
 * `TakebackLedger::request` shares. It reads the game this call would
 * replace, in the same call, so an action that ends the game cannot land
 * between the check and the restore, whatever board the client is still
 * presenting.
 *
 * Import, recovery and the debug panel's deliberate import use
 * [`restore_game_state`], which admits any game.
 */
export function undo_to_checkpoint(json_str: string, expected_scope: string): any;

/**
 * Validate a probe response through the engine's own extraction and decoding.
 *
 * The transport deliberately returns non-2xx bodies rather than rejecting, so
 * that a vendor's error message survives to be shown. That makes "bytes came
 * back" a meaningless success signal -- a rejected key and an unknown model
 * both arrive as well-formed bodies. This is the authority that says whether a
 * reply is one the game path could actually use.
 */
export function validateLlmProbeResponse(provider_label: string, status: number, response_body: string): any;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly __wbg_statecodechandle_free: (a: number, b: number) => void;
    readonly admitDeckPrintings: (a: any) => [number, number, number];
    readonly amountAssignmentControls: (a: any, b: number, c: number) => [number, number, number];
    readonly apply_seat_mutation: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly bestOfThreeCeilingForFormat: (a: any) => any;
    readonly buildLlmDecisionRequest: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number) => [number, number, number];
    readonly buildLlmProbeRequest: (a: number, b: number) => [number, number, number];
    readonly build_ai_card_subset: () => [number, number, number, number];
    readonly cancel_takeback_js: (a: number) => [number, number, number];
    readonly canonicalCardNames: (a: any) => [number, number, number];
    readonly capture_local_checkpoint: (a: number, b: number) => [number, number, number];
    readonly checkDeckPrintingsBounds: (a: any) => [number, number];
    readonly classify_deck_js: (a: any) => [number, number, number];
    readonly clear_game_state: () => void;
    readonly clear_replay_playback: () => void;
    readonly commanderCandidates: (a: any, b: any) => [number, number, number];
    readonly commanderPartnerCandidates: (a: number, b: number, c: any, d: any) => [number, number, number];
    readonly companionCandidates: (a: any) => [number, number, number];
    readonly create_initial_state: () => any;
    readonly customFormatFromLobbyConfig: (a: number, b: number, c: any) => [number, number, number];
    readonly deckCopyLimit: (a: number, b: number) => any;
    readonly deckSupplyForFormat: (a: any) => any;
    readonly deck_signals_for_deck: (a: any) => [number, number, number];
    readonly decodeDeckSleeve: (a: any) => [number, number, number];
    readonly drive_contest_js: (a: number, b: number, c: number, d: number, e: number, f: any) => any;
    readonly eligible_local_checkpoints: (a: any) => [number, number, number];
    readonly estimate_bracket_for_deck: (a: any) => [number, number, number];
    readonly evaluateDeckFormatGate: (a: any) => [number, number, number];
    readonly evaluate_deck_compatibility_js: (a: any) => [number, number, number];
    readonly export_game_state_json: () => [number, number, number, number];
    readonly export_replay_log: () => [number, number, number, number];
    readonly formatConfigForCustomRules: (a: any) => [number, number, number];
    readonly getAiActionProposalFromLlmResponse: (a: number, b: number, c: number, d: number, e: number, f: number, g: number, h: number, i: number, j: number, k: number) => [number, number, number];
    readonly getBracketDifficultyTable: () => [number, number, number];
    readonly getChallengeDeckRegistry: () => any;
    readonly getFormatRegistry: () => any;
    readonly get_ai_action_proposal: (a: number, b: number, c: number) => [number, number, number];
    readonly get_ai_action_proposal_from_scores: (a: number, b: number, c: number, d: number, e: number, f: bigint) => [number, number, number];
    readonly get_ai_action_proposal_from_scores_with_diagnostics: (a: number, b: number, c: number, d: number, e: number, f: bigint) => [number, number, number];
    readonly get_ai_action_proposal_with_diagnostics: (a: number, b: number, c: number) => [number, number, number];
    readonly get_ai_loop_key_proposal: (a: number, b: number) => [number, number, number];
    readonly get_ai_scored_candidates: (a: number, b: number, c: number, d: bigint) => [number, number, number];
    readonly get_ai_tactical_action_proposal: (a: number, b: number, c: number) => [number, number, number];
    readonly get_ai_tactical_action_proposal_with_diagnostics: (a: number, b: number, c: number) => [number, number, number];
    readonly get_card_face_data: (a: number, b: number) => any;
    readonly get_card_parse_details: (a: number, b: number) => any;
    readonly get_card_rulings: (a: number, b: number) => any;
    readonly get_filtered_game_state: (a: number) => any;
    readonly get_game_state: () => any;
    readonly get_legal_actions_for_viewer_js: (a: number) => any;
    readonly get_legal_actions_js: () => any;
    readonly get_stack_pressure: () => any;
    readonly get_viewer_snapshot_js: (a: number) => any;
    readonly get_viewer_transition_snapshot_js: (a: number, b: any) => any;
    readonly has_replay_recording: () => number;
    readonly hordeSeatingForFormat: (a: any, b: any) => [number, number, number];
    readonly import_game_state: (a: number, b: number) => [number, number];
    readonly inferCommander: (a: any, b: number, c: number) => [number, number, number];
    readonly init_panic_hook: () => void;
    readonly initialize_draft_match_game: (a: any, b: number, c: number, d: any, e: any, f: number, g: number, h: any) => any;
    readonly initialize_draft_match_host_game: (a: any, b: number, c: number, d: any, e: any, f: number, g: number, h: any) => any;
    readonly initialize_game: (a: any, b: number, c: number, d: any, e: any, f: number, g: number) => any;
    readonly initialize_multiplayer_host_game: (a: any, b: number, c: number, d: any, e: any, f: number, g: number, h: number) => any;
    readonly isCardCommanderEligibleForFormat: (a: number, b: number, c: any) => number;
    readonly isCardCompanion: (a: number, b: number) => number;
    readonly is_card_commander_eligible: (a: number, b: number) => number;
    readonly is_local_undo_step: (a: any) => [number, number, number];
    readonly is_multiplayer_mode: () => number;
    readonly legal_targets_for_castable_js: (a: number) => any;
    readonly legal_targets_for_castables_js: (a: any) => any;
    readonly list_token_presets_js: () => any;
    readonly llmProviderCatalog: () => any;
    readonly load_card_database: (a: number, b: number) => [number, number, number];
    readonly load_combo_table: (a: number, b: number) => [number, number, number];
    readonly load_replay_for_playback: (a: number, b: number) => [number, number, number];
    readonly local_game_position: () => [number, number, number];
    readonly maxDeckCopies: (a: number, b: number, c: any) => any;
    readonly pending_takeback_js: () => any;
    readonly ping: () => [number, number];
    readonly preview_action_js: (a: number, b: any) => any;
    readonly preview_interaction_js: (a: number, b: any) => any;
    readonly preview_mana_payment_js: (a: number, b: any) => any;
    readonly project_seat_view: (a: number, b: number) => [number, number, number];
    readonly replay_header_js: () => any;
    readonly replay_length_js: () => number;
    readonly replay_seek_js: (a: number) => [number, number, number];
    readonly request_takeback_js: (a: number, b: number, c: number) => [number, number, number];
    readonly resolveDeckPrintingFinishes: (a: any) => [number, number, number];
    readonly respond_takeback_js: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly restore_game_state: (a: number, b: number) => [number, number];
    readonly restore_turn_checkpoint: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly resume_multiplayer_host_state: (a: number, b: number) => [number, number, number];
    readonly resume_restored_game_state: () => [number, number, number];
    readonly search_cards_js: (a: any) => [number, number, number];
    readonly selectAiPod: (a: any, b: any) => [number, number, number];
    readonly set_debug_hand_reveal: (a: number) => void;
    readonly set_multiplayer_mode: (a: number) => void;
    readonly sideboardPolicyForFormat: (a: any) => [number, number, number];
    readonly signatureSpellSelectionPolicy: (a: any) => [number, number, number];
    readonly state_codec_decode: (a: number, b: number, c: number) => [number, number, number];
    readonly state_codec_encode: (a: number, b: number) => [number, number, number, number];
    readonly state_codec_for_viewer: (a: number) => [number, number, number];
    readonly state_codec_from_json: (a: number, b: number) => [number, number, number];
    readonly statecodechandle_clone_handle: (a: number) => number;
    readonly statecodechandle_hash: (a: number) => [number, number];
    readonly statecodechandle_json: (a: number) => [number, number];
    readonly statecodechandle_json_bytes: (a: number) => [number, number];
    readonly statecodechandle_revision: (a: number) => [number, bigint];
    readonly statecodechandle_with_revision: (a: number, b: bigint) => number;
    readonly submit_action: (a: number, b: any) => any;
    readonly submit_ai_action_proposal: (a: number, b: number, c: number, d: any) => any;
    readonly submit_interaction_js: (a: number, b: any, c: number, d: number) => any;
    readonly take_last_panic_message: () => [number, number];
    readonly undo_to_checkpoint: (a: number, b: number, c: number, d: number) => [number, number, number];
    readonly validateLlmProbeResponse: (a: number, b: number, c: number, d: number, e: number) => any;
    readonly __wbindgen_malloc: (a: number, b: number) => number;
    readonly __wbindgen_realloc: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_exn_store: (a: number) => void;
    readonly __externref_table_alloc: () => number;
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __wbindgen_free: (a: number, b: number, c: number) => void;
    readonly __externref_table_dealloc: (a: number) => void;
    readonly __wbindgen_start: () => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 *
 * @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
 *
 * @returns {InitOutput}
 */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, calls `WebAssembly.instantiate` directly.
 *
 * @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
 *
 * @returns {Promise<InitOutput>}
 */
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
