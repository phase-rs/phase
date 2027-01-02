/**
 * TypeScript mirrors of the engine's LLM types (`crates/phase-llm`).
 *
 * These are wire shapes only. Nothing in this directory decides what a model is
 * asked, which endpoint is called, how a reply is interpreted, or what happens
 * when one fails — the engine owns all of that. The display layer stores the
 * player's configuration and performs the HTTP call the engine describes.
 */

/** Matches `phase_llm::provider::LlmProvider`'s serialized labels. */
export type LlmProviderId =
  | "OpenAi"
  | "Anthropic"
  | "Gemini"
  | "DeepSeek"
  | "OpenRouter"
  | "Opper"
  | "TrustedRouter"
  | "OpenAiCompatible"
  | "Jev";

/** One row of `phase_llm::catalog::provider_catalog`. */
export interface LlmModelOption {
  id: string;
  label: string;
}

export interface LlmProviderCatalogEntry {
  provider: LlmProviderId;
  value: LlmProviderId;
  displayName: string;
  defaultBaseUrl: string | null;
  defaultModel: string;
  /** Absent when the protocol does not accept an output token limit. */
  defaultMaxOutputTokens?: number;
  requiresApiKey: boolean;
  apiKeyUrl: string;
  models: LlmModelOption[];
  /**
   * Every decision context the engine honours for this provider, so the
   * message-thread toggle appears exactly where it is honoured.
   */
  decisionContexts: LlmDecisionContext[];
}

/**
 * Matches `phase_llm::provider::DecisionContext`: how an endpoint carries one
 * seat's game from one decision to the next.
 *
 * - `selfContained` (the default): every decision is a complete request.
 * - `messageThread`: each seat's game is one Anthropic message thread, so the
 *   model keeps its earlier turns. The engine ignores it for any provider whose
 *   catalog row does not list it in `decisionContexts`.
 */
export type LlmDecisionContext = "selfContained" | "messageThread";

/** Matches `phase_llm::provider::LlmEndpointConfig`. */
export interface LlmEndpointConfig {
  provider: LlmProviderId;
  baseUrl: string | null;
  apiKey: string;
  model: string;
  maxOutputTokens: number | null;
  temperature: number | null;
  decisionContext: LlmDecisionContext;
}

/** Matches `phase_llm::provider::HttpRequestSpec` — executed verbatim. */
export interface LlmHttpRequestSpec {
  url: string;
  method: string;
  headers: { name: string; value: string }[];
  body: string;
  /**
   * What to do with a 3xx answer, as `fetch`'s `redirect` option. The engine
   * sets `"error"` for a request whose body carries a credential: a followed
   * 307/308 would replay that body to the origin `Location` names. Absent means
   * fetch's default.
   */
  redirect?: "follow" | "error";
}

/** Engine output for one game decision request. */
export interface LlmDecisionRequest {
  fingerprint: string;
  optionCount: number;
  /**
   * Characters of prompt the request carries: system and user for a full
   * request, the one update message for a message-thread continue.
   */
  promptChars: number;
  request: LlmHttpRequestSpec;
}

/** Engine output for one draft seat's pick request. */
export interface LlmDraftPickRequest {
  seat: number;
  fingerprint: string;
  optionCount: number;
  requiredPickCount: number;
  /** Characters of prompt the request carries (system + user). */
  promptChars: number;
  request: LlmHttpRequestSpec;
}

/**
 * Matches `phase_llm::wire::TokenUsage`: what a provider reported spending on
 * one call. An absent field is unknown, never zero.
 */
export interface LlmTokenUsage {
  inputTokens?: number | null;
  outputTokens?: number | null;
  cachedInputTokens?: number | null;
  /** Input tokens written to the provider's prompt cache (Anthropic). */
  cacheCreationInputTokens?: number | null;
}

/** What the engine did with one seat's draft response. */
export interface LlmDraftOutcome {
  seat: number;
  used: boolean;
  reasoning?: string;
  error?: string;
  /** Provider-reported token usage for this seat's reply, used or not. */
  usage?: LlmTokenUsage;
}

/**
 * A saved endpoint the player can bind to an AI seat.
 *
 * `apiKey` lives in this record and is deliberately excluded from backup export
 * and cloud sync — see `LLM_ENDPOINTS_KEY` in `constants/storage.ts`.
 * `rememberApiKey` is a tab-scoped opt-in preference stored in `sessionStorage`;
 * when on, the key is copied to `sessionStorage` alongside its destination so it
 * survives a tab reload while that destination is unchanged. Neither `apiKey`
 * nor `rememberApiKey` is written to `localStorage`.
 */
export interface LlmProfile extends LlmEndpointConfig {
  id: string;
  /** Player-chosen name shown in the seat picker ("Claude", "local llama"). */
  name: string;
  /** Off by default and off after any edit that invalidates the config. */
  enabled: boolean;
  /** Opt-in: keep the API key in sessionStorage for this tab only. Off by default. */
  rememberApiKey: boolean;
}

/** The engine-described endpoint half of a profile, without the UI fields. */
export function endpointOf(profile: LlmProfile): LlmEndpointConfig {
  return {
    provider: profile.provider,
    baseUrl: profile.baseUrl,
    apiKey: profile.apiKey,
    model: profile.model,
    maxOutputTokens: profile.maxOutputTokens,
    temperature: profile.temperature,
    decisionContext: profile.decisionContext,
  };
}

/**
 * Phase-authored failure reasons, as codes rather than prose.
 *
 * The UI translates these; the accompanying `detail` is NOT translated because
 * it is data — a vendor's own diagnostic ("Incorrect API key provided",
 * "models/x is not found"), which is the most useful part of the message and
 * must survive verbatim. Only sentences this project wrote become codes.
 */
export type LlmMessageCode =
  | "engineUnavailable"
  | "requestNotBuilt"
  | "undecodable"
  | "emptyBody"
  | "cancelled"
  | "timedOut"
  | "unreachable"
  | "oversized";

export interface LlmFailure {
  code: LlmMessageCode;
  /** Provider- or engine-authored diagnostic, shown verbatim. */
  detail?: string;
}
