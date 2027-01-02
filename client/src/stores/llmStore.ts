import { create } from "zustand";
import { persist } from "zustand/middleware";

import { LLM_ENDPOINTS_KEY } from "../constants/storage";
import { defaultJevRelayOrigin } from "../services/llm/relayOrigin";
import type {
  LlmDecisionContext,
  LlmProfile,
  LlmProviderCatalogEntry,
  LlmProviderId,
} from "../services/llm/types";
import { useMultiplayerStore } from "./multiplayerStore";

/**
 * How a profile is persisted to `localStorage`: everything except the
 * credential and the tab-local opt-in flag.
 *
 * Both `apiKey` and `rememberApiKey` are deliberately absent. A key written to
 * `localStorage` is readable by anything with script access to the origin and
 * outlives the session that needed it, so keys live in memory (or, when the
 * player opts in for the current tab, in `sessionStorage` alongside the
 * destination they were entered for). Keeping `rememberApiKey` out of
 * `localStorage` ensures a fresh tab always starts with the option off.
 * {@link STORED_PROFILE_KEYS} is the allowlist the persister projects through,
 * so a field added to `LlmProfile` is NOT persisted until it is named here.
 */
type StoredProfile = Omit<LlmProfile, "apiKey" | "rememberApiKey">;

const STORED_PROFILE_KEYS = [
  "id",
  "name",
  "provider",
  "baseUrl",
  "model",
  "maxOutputTokens",
  "temperature",
  "decisionContext",
  "enabled",
] as const satisfies readonly (keyof StoredProfile)[];

function withoutCredential(profile: LlmProfile): StoredProfile {
  return Object.fromEntries(
    STORED_PROFILE_KEYS.map((key) => [key, profile[key]]),
  ) as StoredProfile;
}

/**
 * Configured LLM opponent endpoints.
 *
 * LLM opponents are strictly opt-in. An empty profile list — the default, and
 * what every existing installation has — means no LLM code path ever runs and
 * every AI seat is driven by the engine's heuristic AI exactly as before.
 * Binding a seat to a profile is a second, separate opt-in
 * ({@link seatBindings}).
 *
 * Persisted under its own storage key so the credentials never ride along with
 * the portable profile that backup export and cloud sync move off-device.
 */
export interface LlmState {
  profiles: LlmProfile[];
  /**
   * AI seat index (0 = first AI opponent, matching `preferencesStore.aiSeats`)
   * -> the player's explicit choice for that seat: a profile id, or `null` for
   * the built-in engine AI. A seat with NO entry has not been chosen and takes
   * {@link defaultOpponentProfileId}, which is why "engine" is stored rather
   * than deleted.
   */
  seatBindings: Record<number, string | null>;
  /**
   * Profile every AI seat uses unless the player chose otherwise for it.
   * `null` (the default) keeps unchosen seats on the built-in engine AI, so
   * LLM opponents stay opt-in.
   */
  defaultOpponentProfileId: string | null;
  /** Whether bot seats in a draft pod use the bound profile. Off by default. */
  draftEnabled: boolean;
  /** Profile id used by LLM drafters. `null` = the first enabled profile. */
  draftProfileId: string | null;

  addProfile(partial?: Partial<LlmProfile>): string;
  updateProfile(id: string, patch: Partial<LlmProfile>): void;
  removeProfile(id: string): void;
  bindSeat(seatIndex: number, profileId: string | null): void;
  setDefaultOpponentProfileId(id: string | null): void;
  setDraftEnabled(enabled: boolean): void;
  setDraftProfileId(id: string | null): void;
}

const DEFAULT_PROVIDER: LlmProviderId = "OpenAi";

function newProfileId(): string {
  return `llm-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
}

/**
 * Every provider id the app understands, mirroring `ACCEPTED_PROVIDER_LABELS`
 * in `crates/phase-llm/src/provider.rs`. Kept as a literal list so a persisted
 * string can be checked against it without waiting for the async catalog.
 */
const KNOWN_PROVIDERS: readonly LlmProviderId[] = [
  "OpenAi",
  "Anthropic",
  "Gemini",
  "DeepSeek",
  "OpenRouter",
  "Opper",
  "TrustedRouter",
  "OpenAiCompatible",
  "Jev",
] as const;

/**
 * Coerce a persisted provider value to a known id.
 *
 * Applies the same normalization `LlmProvider::from_label` does — case- and
 * punctuation-insensitive — and falls back to `OpenAiCompatible` for anything
 * unrecognised, which is exactly what the engine does with an unknown label.
 */
function normalizeProvider(value: unknown): LlmProviderId {
  if (typeof value !== "string") return DEFAULT_PROVIDER;
  const normalized = value.replace(/[^a-zA-Z0-9]/g, "").toLowerCase();
  const match = KNOWN_PROVIDERS.find(
    (provider) => provider.toLowerCase() === normalized,
  );
  return match ?? "OpenAiCompatible";
}

function normalizeString(value: unknown): string {
  return typeof value === "string" ? value : "";
}

/** `null` means "the provider default"; any non-string is treated the same. */
function normalizeNullableString(value: unknown): string | null {
  return typeof value === "string" ? value : null;
}

export const MAX_OUTPUT_TOKENS = 0xffff_ffff;

/** The engine accepts a positive u32 or null for its default. */
export function normalizeMaxOutputTokens(value: unknown): number | null {
  return typeof value === "number" && Number.isInteger(value) && value > 0 && value <= MAX_OUTPUT_TOKENS
    ? value
    : null;
}

function normalizeFiniteNumber(value: unknown): number | null {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
}

/**
 * Only an explicit `"messageThread"` opts a profile into message threads.
 * Anything else, including the absent field of a profile saved before the
 * setting existed, keeps the self-contained requests it always sent.
 */
function normalizeDecisionContext(value: unknown): LlmDecisionContext {
  return value === "messageThread" ? "messageThread" : "selfContained";
}

/**
 * Profiles recovered from a persisted payload, NORMALIZED to complete records.
 *
 * Storage is not a trusted input: the record can be hand-edited, truncated by a
 * quota failure, or written by a different build. Two failure modes follow, and
 * filtering alone only addresses the first:
 *
 *  - a shape that THROWS during migrate/merge (`profiles` as `null`, an object,
 *    a string, or an array holding `null`) stops `partialize` from ever running,
 *    leaving a pre-v1 credential on disk and the store unconstructable;
 *  - a shape that SURVIVES but is incomplete — `{ id: "p", enabled: true }` is
 *    valid JSON with a string id — reaches the settings UI, which calls
 *    `.trim()` on `model` and `name` and crashes on `undefined`.
 *
 * Every field is therefore coerced to its declared type here, so anything this
 * function returns satisfies `LlmProfile` structurally and no consumer needs a
 * defensive check of its own. Only `id` is load-bearing enough to reject on:
 * without a stable identity a profile cannot be bound to a seat, edited, or
 * removed, so a record lacking one is dropped rather than given a fabricated id.
 */
function readPersistedProfiles(value: unknown): LlmProfile[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((entry): LlmProfile[] => {
    if (typeof entry !== "object" || entry === null || Array.isArray(entry)) return [];
    const record = entry as Record<string, unknown>;
    const id = typeof record.id === "string" ? record.id.trim() : "";
    if (!id) return [];
    return [
      {
        id,
        name: normalizeString(record.name),
        provider: normalizeProvider(record.provider),
        baseUrl: normalizeNullableString(record.baseUrl),
        // Never restored from storage: credentials are not persisted, and a
        // hand-edited record must not smuggle one back in.
        apiKey: "",
        model: normalizeString(record.model),
        maxOutputTokens: normalizeMaxOutputTokens(record.maxOutputTokens),
        temperature: normalizeFiniteNumber(record.temperature),
        decisionContext: normalizeDecisionContext(record.decisionContext),
        // Never restored from localStorage: credentials and tab-scoped opt-in
        // flags are not persisted across tabs or sessions.
        enabled: record.enabled === true && normalizeString(record.model).trim() !== "",
        rememberApiKey: false,
      },
    ];
  });
}

/**
 * Seat bindings recovered from a persisted payload.
 *
 * `profileForSeat` indexes this and `removeProfile` calls `Object.entries` on
 * it, so a `null` or non-object value crashes at the first read rather than at
 * hydration — which is why it is coerced here rather than guarded at each use.
 * A key must look like a seat index and a value must be a profile id; anything
 * else is dropped, since a binding that names neither is usable either way.
 */
function readPersistedSeatBindings(value: unknown): Record<number, string | null> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return {};
  const bindings: Record<number, string | null> = {};
  for (const [key, profileId] of Object.entries(value as Record<string, unknown>)) {
    const seatIndex = Number(key);
    if (!Number.isInteger(seatIndex) || seatIndex < 0) continue;
    // `null` is a real choice (the built-in engine); anything else that is not
    // a non-empty profile id is dropped.
    if (profileId === null) bindings[seatIndex] = null;
    else if (typeof profileId === "string" && profileId) bindings[seatIndex] = profileId;
  }
  return bindings;
}

/**
 * The complete persisted slice, normalized.
 *
 * Validating `profiles` alone left the rest of the record trusted, and every
 * field here is read without a guard somewhere downstream. Normalizing the
 * whole slice in one place keeps "what the store may contain" a single
 * statement rather than a set of assumptions spread across consumers.
 */
function readPersistedState(
  value: unknown,
): Pick<
  LlmState,
  "profiles" | "seatBindings" | "defaultOpponentProfileId" | "draftEnabled" | "draftProfileId"
> {
  const record =
    typeof value === "object" && value !== null && !Array.isArray(value)
      ? (value as Record<string, unknown>)
      : {};
  return {
    profiles: readPersistedProfiles(record.profiles),
    seatBindings: readPersistedSeatBindings(record.seatBindings),
    defaultOpponentProfileId:
      typeof record.defaultOpponentProfileId === "string" && record.defaultOpponentProfileId
        ? record.defaultOpponentProfileId
        : null,
    // Strict: only a real `true` enables drafting, so a truthy string cannot
    // silently switch an LLM into a pod.
    draftEnabled: record.draftEnabled === true,
    draftProfileId: typeof record.draftProfileId === "string" ? record.draftProfileId : null,
  };
}

/** Absent, empty and whitespace-only base URLs all mean "the provider default",
 *  so they must compare equal — otherwise clearing a field the player never set
 *  would count as retargeting and wipe a working key. */
function normalizedBaseUrl(url: string | null | undefined): string {
  return (url ?? "").trim();
}

/**
 * Whether a patch points this profile's credential at a different endpoint.
 *
 * True when the patch changes the provider or the base URL to a different
 * value. A patch that merely restates the current value — which the settings
 * form does on every render — is not a change and must not clear anything.
 */
function retargetsCredential(profile: LlmProfile, patch: Partial<LlmProfile>): boolean {
  const providerMoved = patch.provider != null && patch.provider !== profile.provider;
  const endpointMoved =
    patch.baseUrl !== undefined
    && normalizedBaseUrl(patch.baseUrl) !== normalizedBaseUrl(profile.baseUrl);
  return providerMoved || endpointMoved;
}

/** An enabled profile that names a model but lacks the key its provider needs. */
export function isMissingApiKey(
  profile: LlmProfile,
  catalog: readonly LlmProviderCatalogEntry[],
): boolean {
  return catalog.find((row) => row.provider === profile.provider)?.requiresApiKey === true
    && profile.apiKey.trim() === "";
}

/**
 * A profile is usable only when the player explicitly enabled it, it names a
 * model, and it carries the key its provider requires.
 *
 * The key matters because keys live in memory only: every page load rehydrates
 * an enabled profile with an empty key. The engine refuses to build a request
 * for it (`LlmEndpointConfig::validate`), and the caller then falls back to the
 * built-in AI -- so a profile this gate admitted would be offered for a seat or
 * a draft and then silently do nothing, with no request ever sent. Gating here
 * keeps it out of both until the key is entered again.
 */
export function isProfileUsable(
  profile: LlmProfile | undefined,
  catalog: readonly LlmProviderCatalogEntry[],
): profile is LlmProfile {
  return Boolean(profile?.enabled && profile.model.trim()
    && catalog.some((row) => row.provider === profile.provider)
    && !isMissingApiKey(profile, catalog));
}

export const useLlmStore = create<LlmState>()(
  persist(
    (set, get) => ({
      profiles: [],
      seatBindings: {},
      defaultOpponentProfileId: null,
      draftEnabled: false,
      draftProfileId: null,

      addProfile(partial) {
        const id = newProfileId();
        const profile: LlmProfile = {
          id,
          name: "",
          provider: DEFAULT_PROVIDER,
          baseUrl: null,
          apiKey: "",
          model: "",
          temperature: null,
          // Message threads are opt-in, per profile.
          decisionContext: "selfContained",
          // New profiles start ENABLED: the player has just asked for a provider,
          // so making them find the switch afterwards is a step that only
          // produces a configured-but-inert profile. A half-filled one is still
          // never reachable -- `isProfileUsable` also requires a model and, for
          // a provider that needs one, a key.
          enabled: true,
          // Opt-in only: off by default.
          rememberApiKey: false,
          ...partial,
          maxOutputTokens: normalizeMaxOutputTokens(partial?.maxOutputTokens),
        };
        set((state) => ({ profiles: [...state.profiles, profile] }));
        return id;
      },

      updateProfile(id, patch) {
        set((state) => ({
          profiles: state.profiles.map((profile) => {
            if (profile.id !== id) return profile;
            const next = { ...profile, ...patch };
            if ("maxOutputTokens" in patch) {
              next.maxOutputTokens = normalizeMaxOutputTokens(patch.maxOutputTokens);
            }
            // A credential is scoped to the ENDPOINT it was issued for, which is
            // the provider and the base URL together. Either one changing points
            // the key at a different server: switching provider would send an
            // OpenAI key to Anthropic, and editing the base URL would send it to
            // whatever host was typed — including one the player does not
            // control. The key is therefore dropped on either change, unless
            // this very patch supplies its replacement. `enabled` is left as the
            // player set it: with the key gone, a provider that needs one is
            // unusable until it is re-entered, and one that needs none has no
            // credential to misdirect.
            if (retargetsCredential(profile, patch)) {
              next.apiKey = patch.apiKey ?? "";
            }
            return next;
          }),
        }));
      },

      removeProfile(id) {
        const { seatBindings, draftProfileId, defaultOpponentProfileId } = get();
        // Drop every binding to the removed profile in the same commit, so no
        // seat is left pointing at a profile that no longer exists. Bindings to
        // other surviving profiles (or explicit engine choices) are preserved.
        const remainingBindings = Object.fromEntries(
          Object.entries(seatBindings).filter(([, profileId]) => profileId !== id),
        );
        set((state) => ({
          profiles: state.profiles.filter((profile) => profile.id !== id),
          seatBindings: remainingBindings,
          defaultOpponentProfileId: defaultOpponentProfileId === id ? null : defaultOpponentProfileId,
          draftProfileId: draftProfileId === id ? null : draftProfileId,
        }));
      },

      bindSeat(seatIndex, profileId) {
        // `null` is stored, not deleted: it records that the player chose the
        // built-in engine for this seat, which must keep overriding the default
        // opponent.
        set((state) => ({ seatBindings: { ...state.seatBindings, [seatIndex]: profileId } }));
      },

      setDefaultOpponentProfileId(defaultOpponentProfileId) {
        set({ defaultOpponentProfileId });
      },

      setDraftEnabled(draftEnabled) {
        set({ draftEnabled });
      },

      setDraftProfileId(draftProfileId) {
        set({ draftProfileId });
      },
    }),
    {
      name: LLM_ENDPOINTS_KEY,
      version: 1,
      // The credential never reaches storage. A profile rehydrates with an
      // empty `apiKey`, which `isProfileUsable` treats as unconfigured for
      // every provider that requires one.
      partialize: (state) => ({
        profiles: state.profiles.map(withoutCredential),
        seatBindings: state.seatBindings,
        defaultOpponentProfileId: state.defaultOpponentProfileId,
        draftEnabled: state.draftEnabled,
        draftProfileId: state.draftProfileId,
      }),
      // Scrub credentials written by the pre-v1 shape, which persisted them.
      // Runs on every load of a v0 record, so an existing key is removed from
      // disk the first time this build reads it rather than lingering.
      migrate: (persisted, version) => {
        if (typeof persisted !== "object" || persisted === null || Array.isArray(persisted)) {
          // Not a state record at all. Returning it unchanged lets `merge`
          // fall back to the store's defaults rather than throwing here.
          return persisted as LlmState;
        }
        const state = persisted as Partial<LlmState>;
        if (version >= 1) return state as LlmState;
        // `merge` normalizes the whole slice regardless; doing it here too
        // keeps a v0 record's credential from surviving the migration step.
        return { ...state, ...readPersistedState(state) } as LlmState;
      },
      // `partialize` stops FUTURE writes from carrying a credential, but a key
      // already on disk would linger there until the next state change. Forcing
      // one write immediately after rehydration re-persists through
      // `partialize` and removes it now, which is the difference between "we
      // stopped storing keys" and "your stored key is gone".
      onRehydrateStorage: () => (state) => {
        if (!state) return;
        // Deferred, not immediate. Persist can invoke this callback
        // SYNCHRONOUSLY during `create(...)` when the storage is synchronous, at
        // which point `useLlmStore` is still in its temporal dead zone and
        // touching it throws a ReferenceError that would take the whole module
        // down at import. A microtask runs after construction has completed, and
        // nothing depends on the scrub landing sooner: `merge` has already
        // blanked the credential in memory, so this write only rewrites the
        // stored record through `partialize` to remove it from disk.
        queueMicrotask(() => {
          useLlmStore.setState((current) => ({
            profiles: current.profiles.map((profile) => ({ ...profile })),
          }));
        });
      },
      merge: (persisted, current) => ({
        // The persisted slice goes through `readPersistedState` rather than
        // being spread raw: spreading `incoming` let any field the record
        // happened to carry through untyped, so `{seatBindings: null}` survived
        // hydration and then crashed at the first read.
        ...current,
        ...readPersistedState(persisted),
      }),
    },
  ),
);

/**
 * The profile bound to an AI seat, usable or not, or `undefined` when none is.
 *
 * The seat's own choice wins, including an explicit choice of the built-in
 * engine; only a seat the player never chose falls through to the default
 * opponent. It needs no provider catalog, so a store listener can resolve a
 * seat the same way {@link profileForSeat} does.
 */
export function boundProfileForSeat(state: LlmState, seatIndex: number): LlmProfile | undefined {
  const choice = state.seatBindings[seatIndex];
  const id = choice === undefined ? state.defaultOpponentProfileId : choice;
  if (!id) return undefined;
  return state.profiles.find((candidate) => candidate.id === id);
}

/**
 * The profile driving an AI seat, or `undefined` when the seat is heuristic:
 * the seat's bound profile ({@link boundProfileForSeat}), if it is usable.
 * This is the single authority the setup picker and the game loop both read,
 * so what the picker shows is what the game will do.
 */
export function profileForSeat(
  state: LlmState,
  seatIndex: number,
  catalog: readonly LlmProviderCatalogEntry[],
): LlmProfile | undefined {
  const profile = boundProfileForSeat(state, seatIndex);
  return isProfileUsable(profile, catalog) ? profile : undefined;
}

/** The profile LLM drafters use, or `undefined` when drafting stays heuristic. */
export function draftProfile(
  state: LlmState,
  catalog: readonly LlmProviderCatalogEntry[],
): LlmProfile | undefined {
  if (!state.draftEnabled) return undefined;
  const explicit = state.profiles.find((profile) => profile.id === state.draftProfileId);
  if (isProfileUsable(explicit, catalog)) return explicit;
  return state.profiles.find((profile) => isProfileUsable(profile, catalog));
}

/**
 * A key is scoped to the endpoint it was entered for. A Jev profile with no
 * endpoint of its own relays through the hosting server, so that server IS the
 * key's destination, and `updateProfile`'s retarget rule cannot see it move: the
 * profile does not change when the player picks another server. Without this, a
 * key typed while hosting on server A would be sent to a custom server B on the
 * next probe, game or draft.
 *
 * So the key is dropped whenever the derived relay origin changes, the same
 * consequence `updateProfile` applies when the provider or an explicit endpoint
 * changes. A profile with an explicit endpoint is unaffected: its destination
 * does not depend on the hosting server. Subscribing here, beside the store the
 * keys live in, means it holds whichever surface holds the key.
 */
function dropRelayKeysOnOriginChange(): void {
  // Test doubles for the multiplayer store may not implement `subscribe`.
  if (typeof useMultiplayerStore?.subscribe !== "function") return;
  useMultiplayerStore.subscribe((state, previous) => {
    if (
      defaultJevRelayOrigin(state.hostingServer) === defaultJevRelayOrigin(previous.hostingServer)
    ) {
      return;
    }
    const derivesRelay = (profile: LlmProfile) =>
      profile.provider === "Jev" && !profile.baseUrl?.trim() && profile.apiKey !== "";
    if (!useLlmStore.getState().profiles.some(derivesRelay)) return;
    useLlmStore.setState((current) => ({
      profiles: current.profiles.map((profile) =>
        derivesRelay(profile) ? { ...profile, apiKey: "" } : profile,
      ),
    }));
  });
}

dropRelayKeysOnOriginChange();

// ── Session-persisted API keys: sessionStorage, not localStorage ───────────────
//
// When a player opts in via `rememberApiKey`, both that tab-local preference
// and the API key (bound to its provider and effective endpoint) are copied to
// `sessionStorage`. This survives a tab reload while the destination matches,
// and clears when the tab closes. Neither field is written to `localStorage` or
// included in backup export or cloud sync.
//
// Residual risk: while the tab is open, any script executing on the origin can
// read `sessionStorage`, and browsers may persist `sessionStorage` to disk for
// session restore. Keeping this strictly opt-in (off by default, per tab)
// limits that exposure to players who explicitly choose it.
//
// Every existing clear rule applies to the stored copy too:
// - Changing provider or endpoint clears it (handled in `updateProfile`)
// - Changing the Jev relay origin clears it (handled in `dropRelayKeysOnOriginChange`)
// - Destination mismatch on reload (e.g. relay or endpoint edited in another
//   tab) refuses restoration and prunes the stale entry (handled in
//   `hydrateSessionApiKeys`)
// - Turning the option off or removing the profile deletes it

const LLM_API_KEYS_SESSION_KEY = "phase-llm-api-keys";
const LLM_REMEMBER_API_KEYS_SESSION_KEY = "phase-llm-remember-api-keys";

interface SessionApiKeyEntry {
  apiKey: string;
  provider: LlmProviderId;
  endpoint: string;
}

/** Map of profile id -> destination-bound API key entry, stored in sessionStorage. */
type SessionApiKeyMap = Record<string, SessionApiKeyEntry>;

/**
 * The destination a profile's key is bound to: its explicit `baseUrl` when set,
 * the resolved Jev relay origin when `provider === "Jev"` without an explicit
 * `baseUrl`, or `""` for a provider's default endpoint. Returns `null` when a
 * Jev relay origin cannot be derived.
 */
function effectiveEndpointOf(profile: LlmProfile): string | null {
  const explicit = normalizedBaseUrl(profile.baseUrl);
  if (explicit) return explicit;
  if (profile.provider === "Jev") {
    return defaultJevRelayOrigin(useMultiplayerStore.getState().hostingServer) ?? null;
  }
  return "";
}

/** Reads and validates the destination-bound API key map from sessionStorage.
 *  Any failure (absent, quota, disabled, malformed) yields an empty map — keys
 *  then simply do not survive, exactly as a fresh tab. */
function readSessionApiKeys(): SessionApiKeyMap {
  try {
    const raw = sessionStorage.getItem(LLM_API_KEYS_SESSION_KEY);
    if (raw === null) return {};
    const parsed = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return {};
    const result: SessionApiKeyMap = {};
    for (const [id, value] of Object.entries(parsed)) {
      if (typeof value !== "object" || value === null || Array.isArray(value)) continue;
      const entry = value as Record<string, unknown>;
      if (
        typeof entry.apiKey === "string"
        && entry.apiKey !== ""
        && typeof entry.provider === "string"
        && KNOWN_PROVIDERS.includes(entry.provider as LlmProviderId)
        && typeof entry.endpoint === "string"
      ) {
        result[id] = {
          apiKey: entry.apiKey,
          provider: entry.provider as LlmProviderId,
          endpoint: entry.endpoint,
        };
      }
    }
    return result;
  } catch {
    return {};
  }
}

/** Writes the API key map to sessionStorage, removing the key entirely when
 *  the map is empty so a cleared session leaves nothing behind. On write
 *  failure, removes any previous stored map so reload cannot restore a
 *  superseded key. */
function writeSessionApiKeys(keys: SessionApiKeyMap): void {
  try {
    if (Object.keys(keys).length === 0) {
      sessionStorage.removeItem(LLM_API_KEYS_SESSION_KEY);
      return;
    }
    sessionStorage.setItem(LLM_API_KEYS_SESSION_KEY, JSON.stringify(keys));
  } catch {
    // A failed write leaves the previous map in storage. Remove it so a
    // reload does not restore a superseded key. Keys then do not survive a
    // refresh, the same as a fresh tab.
    try {
      sessionStorage.removeItem(LLM_API_KEYS_SESSION_KEY);
    } catch {
      // Storage is unavailable, so no stale entry can persist.
    }
  }
}

function readSessionRememberedIds(): Set<string> {
  try {
    const raw = sessionStorage.getItem(LLM_REMEMBER_API_KEYS_SESSION_KEY);
    if (raw === null) return new Set();
    const parsed = JSON.parse(raw);
    if (!Array.isArray(parsed)) return new Set();
    return new Set(parsed.filter((id): id is string => typeof id === "string" && id !== ""));
  } catch {
    return new Set();
  }
}

function writeSessionRememberedIds(ids: readonly string[]): void {
  try {
    if (ids.length === 0) {
      sessionStorage.removeItem(LLM_REMEMBER_API_KEYS_SESSION_KEY);
      return;
    }
    sessionStorage.setItem(LLM_REMEMBER_API_KEYS_SESSION_KEY, JSON.stringify(ids));
  } catch {
    try {
      sessionStorage.removeItem(LLM_REMEMBER_API_KEYS_SESSION_KEY);
    } catch {
      // Storage is unavailable.
    }
  }
}

function buildSessionApiKeyMap(profiles: readonly LlmProfile[]): SessionApiKeyMap {
  const keys: SessionApiKeyMap = {};
  for (const profile of profiles) {
    if (!profile.rememberApiKey || !profile.apiKey) continue;
    const endpoint = effectiveEndpointOf(profile);
    if (endpoint === null) continue;
    keys[profile.id] = {
      apiKey: profile.apiKey,
      provider: profile.provider,
      endpoint,
    };
  }
  return keys;
}

function sessionApiKeyMapsEqual(a: SessionApiKeyMap, b: SessionApiKeyMap): boolean {
  const aIds = Object.keys(a);
  if (aIds.length !== Object.keys(b).length) return false;
  return aIds.every((id) => {
    const lhs = a[id];
    const rhs = b[id];
    return (
      rhs !== undefined
      && lhs.apiKey === rhs.apiKey
      && lhs.provider === rhs.provider
      && lhs.endpoint === rhs.endpoint
    );
  });
}

function buildRememberedIds(profiles: readonly LlmProfile[]): string[] {
  return profiles.filter((profile) => profile.rememberApiKey).map((profile) => profile.id);
}

function stringArraysEqual(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((value, index) => value === b[index]);
}

/**
 * Loads tab-scoped `rememberApiKey` preferences and destination-matched API
 * keys from `sessionStorage` into the store. Runs once at module load, after
 * `create` has finished `localStorage` hydration, and is exported so tests can
 * drive it against seeded storage.
 */
export function hydrateSessionApiKeys(): void {
  const rememberedIds = readSessionRememberedIds();
  const hydrated = readSessionApiKeys();
  if (rememberedIds.size === 0 && Object.keys(hydrated).length === 0) return;

  let pruned = false;
  useLlmStore.setState((current) => {
    const profileIds = new Set(current.profiles.map((p) => p.id));
    const nextProfiles = current.profiles.map((profile) => {
      const remembered = rememberedIds.has(profile.id);
      const entry = hydrated[profile.id];
      if (!remembered) {
        if (entry !== undefined) {
          delete hydrated[profile.id];
          pruned = true;
        }
        return profile;
      }
      const currentEndpoint = effectiveEndpointOf(profile);
      const matchesDestination =
        entry !== undefined
        && currentEndpoint !== null
        && entry.provider === profile.provider
        && entry.endpoint === currentEndpoint;
      if (matchesDestination) {
        return { ...profile, rememberApiKey: true, apiKey: entry.apiKey };
      }
      if (entry !== undefined) {
        delete hydrated[profile.id];
        pruned = true;
      }
      return { ...profile, rememberApiKey: true, apiKey: "" };
    });

    // Prune orphaned sessionStorage entries for profiles that no longer exist
    // (e.g., deleted in another tab). This covers both the API key map and
    // the remembered-ids set.
    for (const id of Object.keys(hydrated)) {
      if (!profileIds.has(id)) {
        delete hydrated[id];
        pruned = true;
      }
    }
    for (const id of rememberedIds) {
      if (!profileIds.has(id)) {
        rememberedIds.delete(id);
        pruned = true;
      }
    }

    return { profiles: nextProfiles };
  });

  if (pruned) {
    writeSessionApiKeys(hydrated);
    writeSessionRememberedIds(Array.from(rememberedIds));
  }
}

hydrateSessionApiKeys();

// Mirror every later change to `rememberApiKey` or remembered API keys back to
// sessionStorage, skipping writes when neither projection changed.
useLlmStore.subscribe((state, prev) => {
  const nextRemembered = buildRememberedIds(state.profiles);
  const prevRemembered = buildRememberedIds(prev.profiles);
  if (!stringArraysEqual(nextRemembered, prevRemembered)) {
    writeSessionRememberedIds(nextRemembered);
  }

  const nextKeys = buildSessionApiKeyMap(state.profiles);
  const prevKeys = buildSessionApiKeyMap(prev.profiles);
  if (!sessionApiKeyMapsEqual(nextKeys, prevKeys)) {
    writeSessionApiKeys(nextKeys);
  }
});
