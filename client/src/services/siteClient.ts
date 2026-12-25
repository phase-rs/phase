import type { SiteFormat } from "../data/formatCatalog.gen";

export type { SiteFormat };

export interface SiteRotationSlot {
  format_id: string;
  format_name: string;
  reason: string;
  interest: number;
  floor: boolean;
  format?: SiteFormat;
}

export interface SiteWeekSchedule {
  week_index: number;
  week_start_unix: number;
  season_index: number;
  week_in_season: number;
  cycle_index: number;
  week_in_cycle: number;
  slots: SiteRotationSlot[];
}

export interface SiteRotation {
  now_ms: number;
  current_week_unix: number;
  week_start_unix: number;
  slots_per_week: number;
  season_weeks: number;
  floor_opt_ins: number;
  static_queue_ids: string[];
  house_format_id?: string | null;
  house_interval_weeks?: number;
  heirloom_night?: { weekday: string; time_utc: string };
  current: SiteWeekSchedule;
  upcoming: SiteWeekSchedule[];
  interest: Record<string, number>;
}

export interface SiteCatalogResponse {
  version: number;
  total: number;
  catalog_total: number;
  gatherling_count: number;
  static_queue_ids: string[];
  rotation_pool_ids?: string[];
  house_format_id?: string | null;
  min_curated_decks?: number;
  slots_per_week: number;
  season_weeks: number;
  rotation_cycle_weeks: number;
  floor_opt_ins: number;
  formats: SiteFormatWithReadiness[];
}

export interface SiteFormatWithReadiness extends SiteFormat {
  ready?: boolean;
  curated_decks?: number;
}

export interface PremadeDeckEntry {
  name: string;
  count: number;
}

export interface PremadeDeck {
  id: string;
  name: string;
  format_ids: string[];
  difficulty: string;
  archetype: string;
  plan: string;
  main: PremadeDeckEntry[];
  sideboard: PremadeDeckEntry[];
  fallback?: boolean;
}

export interface PremadeDecksResponse {
  format_id: string;
  decks: PremadeDeck[];
  curated_count?: number;
  ready?: boolean;
  min_curated_decks?: number;
  fallback_available: boolean;
}

export interface SiteCard {
  name: string;
  rarity: string;
  colors: string[];
  sets: string[];
  free: boolean;
}

export interface SiteCardsResponse {
  total: number;
  free: boolean;
  note: string;
  sets: string[];
  cards: SiteCard[];
}

export interface SiteQuickMatch {
  recommended: {
    format_id: string;
    name: string;
    waiting: number;
    curated_count: number;
    reason: string;
  };
  excluded: string[];
  ready_formats: number;
}

export interface SiteEnjoyment {
  format_id: string;
  votes: number;
  winner_votes: number;
  loser_votes: number;
  draw_votes: number;
  winner_avg: number | null;
  loser_avg: number | null;
  combined: number;
  smoothed: number;
  score_100: number;
  rotation_multiplier: number;
  prior_weight: number;
}

export interface SiteUser {
  id: number;
  handle: string;
  display_name: string;
}

export interface QueueEntry {
  entry_id: string;
  format_id: string;
  universes_beyond: boolean;
  status: "waiting" | "matched" | "cancelled" | string;
  match_token: string | null;
  opponent: string | null;
  deck_kind: string;
  premade_id: string | null;
}

export interface SitePacksEntry {
  set_code: string;
  count: number;
}

export interface SiteEconomy {
  packs: SitePacksEntry[];
  wildcards: Record<string, number>;
  pack_points: number;
  packs_to_next: number;
  today: { match_pack_points_used: number; match_pack_points_cap: number; matches_played: number };
  day: string;
}

export interface SiteQuest {
  slot: number;
  quest_id: string;
  target: number;
  counter: string;
  progress: number;
  claimed: boolean;
}

export interface SiteCollectionCard {
  name: string;
  rarity: string;
  copies: number;
}

export interface SiteCollection {
  cards: SiteCollectionCard[];
  owned_unique: number;
  pool_unique: number;
  basics_unlimited: boolean;
}

export interface SiteRankedTicket {
  ticket: string;
  queue_id: string;
  season: number;
  deck_bucket: number;
  mmr: number;
  rank: string;
  tier: string;
  division: number;
  placements_remaining: number;
  placements_boost: boolean;
}

export interface SiteRankQueue {
  queue_id: string;
  season: number;
  mmr: number;
  peak_mmr: number;
  rank: string;
  tier: string;
  division: number;
  wins: number;
  losses: number;
  draws: number;
  games: number;
  placements_remaining: number;
  free_pass_points: number;
  season_reward_packs: number;
  season_reward_cosmetic: string;
}

export interface SiteRankMe {
  season: number;
  queues: SiteRankQueue[];
  claim_window_days: number;
  soft_reset_formula: string;
}

export interface SiteLeaderboard {
  queue_id: string;
  season: number;
  players: Array<{
    handle: string;
    display_name: string;
    mmr: number;
    peak_mmr: number;
    rank: string;
    wins: number;
    losses: number;
    draws: number;
  }>;
}

export interface SiteShareResult {
  token: string;
  url: string;
  image: string;
  summary: string;
}

export type SiteDeckChoice =
  | { kind: "premade"; premade_id: string }
  | { kind: "custom"; main: PremadeDeckEntry[]; sideboard?: PremadeDeckEntry[] };

function apiBase(): string {
  const base = (import.meta.env.VITE_SITE_API_URL as string | undefined) ?? "";
  return base.replace(/\/$/, "");
}

export class SiteApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.name = "SiteApiError";
    this.status = status;
  }
}

async function request<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(`${apiBase()}${path}`, {
    credentials: "same-origin",
    ...init,
    headers: {
      Accept: "application/json",
      ...(init?.body ? { "Content-Type": "application/json" } : {}),
      ...(init?.headers ?? {}),
    },
  });
  let payload: unknown = null;
  const text = await response.text();
  try {
    payload = text ? JSON.parse(text) : null;
  } catch {
    payload = null;
  }
  if (!response.ok) {
    const message =
      payload && typeof payload === "object" && "error" in payload && typeof (payload as { error: unknown }).error === "string"
        ? (payload as { error: string }).error
        : `Request failed (${response.status})`;
    throw new SiteApiError(response.status, message);
  }
  return payload as T;
}

function post<T>(path: string, body: unknown): Promise<T> {
  return request<T>(path, { method: "POST", body: JSON.stringify(body) });
}

export const siteApi = {
  catalog: (params?: { source?: string; q?: string }) => {
    const query = new URLSearchParams();
    if (params?.source) query.set("source", params.source);
    if (params?.q) query.set("q", params.q);
    const suffix = query.toString();
    return request<SiteCatalogResponse>(`/api/catalog${suffix ? `?${suffix}` : ""}`);
  },
  rotation: (weeks = 1) => request<SiteRotation>(`/api/rotation?weeks=${Math.min(Math.max(weeks, 1), 12)}`),
  interest: (formatId: string) =>
    post<{ format_id: string; season: number; count: number; floor_opt_ins: number; meets_floor: boolean }>("/api/interest", {
      format_id: formatId,
    }),
  premadeDecks: (formatId: string) =>
    request<PremadeDecksResponse>(`/api/premade-decks?format_id=${encodeURIComponent(formatId)}`),
  joinQueue: (body: { format_id: string; universes_beyond?: boolean; deck?: SiteDeckChoice }) =>
    post<QueueEntry>("/api/queue/join", body),
  quickMatch: (exclude: string[] = []) =>
    request<SiteQuickMatch>(
      `/api/quick-match${exclude.length ? `?exclude=${encodeURIComponent(exclude.join(","))}` : ""}`,
    ),
  cards: () => request<SiteCardsResponse>("/api/cards"),
  enjoyment: (formatId: string) =>
    request<SiteEnjoyment>(`/api/enjoyment?format_id=${encodeURIComponent(formatId)}`),
  postEnjoyment: (body: {
    format_id: string;
    match_id: string;
    result: "win" | "loss" | "draw";
    answer: "yes" | "maybe" | "no";
  }) => post<{ ok: boolean; recorded: boolean; already_recorded: boolean }>("/api/enjoyment", body),
  pollQueue: (entryId: string) => request<QueueEntry>(`/api/queue/poll?entry_id=${encodeURIComponent(entryId)}`),
  leaveQueue: (entryId: string) => post<{ entry_id: string; cancelled: boolean }>("/api/queue/leave", { entry_id: entryId }),
  signup: (body: { handle: string; password: string; display_name?: string }) =>
    post<{ user: SiteUser; starter: { packs: number; cards: number } }>("/api/auth/signup", body),
  login: (body: { handle: string; password: string }) => post<{ user: SiteUser }>("/api/auth/login", body),
  logout: () => post<{ ok: boolean }>("/api/auth/logout", {}),
  me: () => request<{ user: SiteUser; duels_played: number; low_friction: Record<string, unknown> }>("/api/auth/me"),
  economy: () => request<SiteEconomy>("/api/me/economy"),
  collection: () => request<SiteCollection>("/api/me/collection"),
  quests: () => request<{ day: string; quests: SiteQuest[] }>("/api/me/quests"),
  openPack: (setCode: string) =>
    post<{ set_code: string; cards: Array<{ name: string; rarity: string }>; wildcards: Array<{ rarity: string; count: number }>; remaining_packs: number }>(
      `/api/me/packs/${encodeURIComponent(setCode)}/open`,
      {},
    ),
  craft: (cardName: string) => post<{ card_name: string; copies: number }>("/api/me/craft", { card_name: cardName }),
  reportMatch: (body: {
    match_id: string;
    format_id: string;
    mode: "ranked" | "casual" | "ai";
    result: "win" | "loss" | "draw" | "complete";
    counts?: Record<string, number>;
  }) => post<Record<string, unknown>>("/api/matches", body),
  issueRankedTicket: (queueId: string, deck?: SiteDeckChoice) =>
    post<SiteRankedTicket>("/api/ranked/tickets", deck ? { queue_id: queueId, deck } : { queue_id: queueId }),
  reportRanked: (body: { ticket: string; opponent_ticket: string; result: "win" | "loss" | "draw" }) =>
    post<Record<string, unknown>>("/api/ranked/report", body),
  rankMe: () => request<SiteRankMe>("/api/rank/me"),
  leaderboard: (queueId: string) => request<SiteLeaderboard>(`/api/rank/leaderboard?queue_id=${encodeURIComponent(queueId)}`),
  claimReward: (season: number, queueId: string) =>
    post<{ claimed: boolean; season: number; queue_id: string; tier: string; packs: number; set_code: string; cosmetic: string }>(
      "/api/rank/claim",
      { season, queue_id: queueId },
    ),
  shareResult: (body: { format: string; result: string; deck?: string; opponent?: string; event?: string; date?: string }) =>
    post<SiteShareResult>("/api/share/result", body),
};
