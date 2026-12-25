/**
 * Draft Pod Lobby — 8-seat grid with bot-fill controls and start button.
 *
 * Displays the current pod state as an 8-seat grid where each seat shows:
 * - Host (seat 0): always filled, highlighted
 * - Connected guests: display name + connected indicator
 * - Empty seats: "Waiting..." or "Bot" if bot-fill is enabled
 *
 * Host-only controls:
 * - Bot-fill toggle (fill remaining seats with bots on start)
 * - Start Draft button (enabled when at least 2 seats are filled or bot-fill is on)
 * - Kick player buttons for connected guests
 *
 * Guest view:
 * - Read-only seat grid with their seat highlighted
 * - Waiting for host to start
 *
 * A server-hosted (native) pod renders the server's readings instead: the
 * grid is the admitted view's published seats, and a seat is labelled a bot
 * only once published as one. Start, the filled count and a refused start's
 * text read the start readiness the server publishes beside that view, and a
 * seat card offers Replace with Bot exactly where the server publishes it as
 * the host's offer. With no readings, nothing opens: no count, no Start and
 * no Replace. Its host has no bot fill and no Kick. The P2P pod keeps the
 * rules above.
 */

import { useCallback } from "react";
import type { TFunction } from "i18next";
import { useTranslation } from "react-i18next";

import {
  distinctJoined,
  type DraftPlayerView,
  type PackDistribution,
  type PodPolicy,
  type PostDraftPlay,
  type SeatPublicView,
  type TournamentFormat,
} from "../../adapter/draft-adapter";
import { CUSTOM_CUBE_SET_CODE } from "../../adapter/draftKinds";
import { menuButtonClass } from "../menu/buttonStyles";
import {
  DRAFT_START_SEATS_UNFILLED,
  useMultiplayerDraftStore,
} from "../../stores/multiplayerDraftStore";
import { storedDraftErrorMessage, useDraftPodStore } from "../../stores/draftPodStore";
import { useEffectiveOffline } from "../../stores/connectivityStore";
import { draftKindLabels, type DraftKind } from "./draftKind";
import { BotIndicator } from "./BotIndicator";
import { copyText } from "../../services/copyText";

// ── Seat Card ─────────────────────────────────────────────────────────

interface SeatCardProps {
  seat: SeatPublicView;
  isHost: boolean;
  isLocalSeat: boolean;
  /**
   * Will an empty seat actually receive a bot? NOT the host's checkbox, which
   * is only a request: the answer also needs the engine to have published a
   * procedure at all, so a seat is never labelled "Bot" on the strength of a
   * request whose effect is still unknown. Labelling an empty seat "Bot" when
   * none arrives promises the host a player that never comes, and tells them a
   * short pod is accounted for when it is not.
   */
  botFillWillSeatBots: boolean;
  canKick: boolean;
  onKick: () => void;
  /** A native host's replacement of this seat with a bot; absent where none is offered. */
  replace?: { label: string; onReplace: () => void };
}

function SeatCard({
  seat,
  isHost,
  isLocalSeat,
  botFillWillSeatBots,
  canKick,
  onKick,
  replace,
}: SeatCardProps) {
  const { t } = useTranslation("draft");
  const isEmpty = !seat.display_name;
  const seatLabel = isEmpty
    ? botFillWillSeatBots
      ? t("lobby.botSeat")
      : t("lobby.waitingSeat")
    : seat.display_name;
  const botLabel = t("lobby.botSeat");

  const borderColor = isLocalSeat
    ? "border-emerald-400/40"
    : seat.connected
      ? "border-white/20"
      : isEmpty
        ? "border-white/8"
        : "border-amber-400/30";

  const bgColor = isLocalSeat
    ? "bg-emerald-400/8"
    : seat.connected
      ? "bg-white/5"
      : isEmpty
        ? "bg-white/2"
        : "bg-amber-400/5";

  return (
    <div
      className={`relative flex flex-col items-center gap-2 rounded-[16px] border p-4 backdrop-blur-md ${borderColor} ${bgColor}`}
    >
      {/* Seat number */}
      <div className="text-xs font-medium text-white/40">
        {t("lobby.seatNumber", { number: seat.seat_index + 1 })}
      </div>

      {/* Status indicator */}
      <div className="flex items-center gap-2">
        <div
          className={`h-2 w-2 rounded-full ${
            seat.connected
              ? "bg-emerald-400"
              : isEmpty && botFillWillSeatBots
                ? "bg-blue-400/60"
                : isEmpty
                  ? "bg-white/20"
                  : "bg-amber-400"
          }`}
        />
        <span
          className={`text-sm font-medium ${
            isEmpty ? "italic text-white/40" : "text-white/80"
          }`}
        >
          {seatLabel}
        </span>
        {seat.is_bot && <BotIndicator label={botLabel} />}
      </div>

      {/* Role badge */}
      {seat.seat_index === 0 && (
        <span className="rounded-full bg-emerald-400/15 px-2 py-0.5 text-[10px] font-semibold text-emerald-300">
          {t("lobby.hostBadge")}
        </span>
      )}

      {/* Kick button (host only, not for self or empty seats) */}
      {canKick && !isEmpty && !isLocalSeat && isHost && (
        <button
          onClick={onKick}
          className="absolute right-2 top-2 rounded px-1.5 py-0.5 text-[10px] text-red-300/60 transition-colors hover:bg-red-400/10 hover:text-red-300"
        >
          {t("lobby.kick")}
        </button>
      )}

      {replace && (
        <button
          onClick={replace.onReplace}
          className="min-h-11 min-w-11 rounded px-2 py-0.5 text-[11px] text-red-300/70 transition-colors hover:bg-red-400/10 hover:text-red-300"
        >
          {replace.label}
        </button>
      )}
    </div>
  );
}

// ── DraftPodLobby ─────────────────────────────────────────────────────

const NO_PUBLISHED_SEATS: readonly SeatPublicView[] = [];

interface LobbyBannerDetails {
  readonly subtitle: string | null;
  readonly summaryItems: readonly string[];
}

function isPodDraftKind(kind: DraftPlayerView["kind"] | undefined): kind is DraftKind {
  switch (kind) {
    case "Premier":
    case "Traditional":
    case "Sealed":
    case "CommanderDraft":
    case "Winston":
      return true;
    default:
      return false;
  }
}

/**
 * Format a set-code lineup for the lobby header: collapse a repeated single set
 * (e.g. `["ISD", "ISD", "ISD"]` → `"ISD"`) while preserving pack order for
 * mixed-set drafts (e.g. `["ISD", "DKA", "DKA"]` → `"ISD · DKA · DKA"`).
 */
function formatSetLineup(codes: readonly string[]): string | null {
  const nonEmpty = codes.filter((code) => typeof code === "string" && code.length > 0);
  if (nonEmpty.length === 0) return null;
  return new Set(nonEmpty).size === 1 ? nonEmpty[0] : nonEmpty.join(" · ");
}

function nonEmptyPackSetCodes(view: DraftPlayerView): string[] {
  if (!Array.isArray(view.pack_set_codes)) return [];
  return view.pack_set_codes.filter((code): code is string => typeof code === "string" && code.length > 0);
}

function sourceLabelFromView(view: DraftPlayerView, t: TFunction<"draft">): string | null {
  const expandedCodes = nonEmptyPackSetCodes(view);
  if (view.source) {
    if (view.source.type === "Cube") {
      const cubeName = view.source.data.name.trim();
      if (cubeName.length > 0) return cubeName;
      if (view.source.data.id === CUSTOM_CUBE_SET_CODE) return t("podSetup.tabs.cube");
      return view.source.data.id || null;
    }
    const { layout } = view.source.data;
    if ("UniformByRound" in layout) {
      // Prefer the engine-expanded per-pack sequence so a short mixed lineup
      // like `["ISD", "DKA"]` in a 3-pack pod renders `"ISD · DKA · DKA"`;
      // `formatSetLineup` still collapses single-set runs like `["TDM", ...]`
      // to `"TDM"`.
      return formatSetLineup(expandedCodes) ?? formatSetLineup(layout.UniformByRound.codes);
    }
    const candidates = distinctJoined(
      layout.Chaos.candidate_codes.filter((code) => typeof code === "string" && code.length > 0),
      " · ",
    );
    return candidates ? t("lobby.chaosSets", { sets: candidates }) : t("podSetup.chaosPacks");
  }
  if (expandedCodes.length === 0) return null;
  if (expandedCodes.every((code) => code === CUSTOM_CUBE_SET_CODE)) {
    return t("podSetup.tabs.cube");
  }
  return formatSetLineup(expandedCodes);
}

function formatLobbyBanner(
  input: {
    readonly kind: DraftKind | null;
    readonly sourceLabel: string | null;
    readonly packCount: number | null;
    readonly distribution: PackDistribution | null;
    /**
     * Whether `podPolicy` alone governs per-pick timers on this transport.
     * True for P2P pods (`P2PDraftHost.startPickTimer` gates on `podPolicy`),
     * false for native server pods whose pick clock is controlled separately
     * by `DraftClockPolicy` / server timer settings not published on the view.
     */
    readonly policyGovernsPickTimer: boolean;
    readonly podPolicy: PodPolicy | null;
    readonly postDraftPlay: PostDraftPlay | null;
    readonly tournamentFormat: TournamentFormat | null;
  },
  t: TFunction<"draft">,
): LobbyBannerDetails {
  const kindLabel = draftKindLabels(t);
  const kindText = input.kind ? t("lobby.draftKind", { kind: kindLabel[input.kind] }) : null;
  const subtitle = input.sourceLabel && kindText
    ? `${input.sourceLabel} — ${kindText}`
    : kindText ?? input.sourceLabel;

  const summaryItems: string[] = [];
  if (input.packCount !== null && input.packCount > 0) {
    summaryItems.push(t("lobby.packCount", { count: input.packCount }));
  }
  const hasPickTimer =
    input.policyGovernsPickTimer
    && input.distribution !== null
    && input.distribution !== "AllAtOnce";
  if (input.podPolicy === "Competitive") {
    summaryItems.push(
      hasPickTimer ? t("lobby.policyCompetitiveTimed") : t("podSetup.policyCompetitive"),
    );
  } else if (input.podPolicy === "Casual") {
    summaryItems.push(
      hasPickTimer ? t("lobby.policyCasualUntimed") : t("podSetup.policyCasual"),
    );
  }
  if (input.postDraftPlay === "TournamentPairings") {
    if (input.tournamentFormat === "Swiss") {
      summaryItems.push(t("podSetup.tournamentSwiss"));
    } else if (input.tournamentFormat === "SingleElimination") {
      summaryItems.push(t("podSetup.tournamentElimination"));
    }
  }

  return { subtitle, summaryItems };
}

interface DraftPodLobbyProps {
  /** The page's exit. It leaves the session once, and goes home only if no successor took the tab while it waited. */
  onLeave: () => void;
}

export function DraftPodLobby({ onLeave }: DraftPodLobbyProps) {
  const { t } = useTranslation("draft");
  const effectiveOffline = useEffectiveOffline();
  const role = useMultiplayerDraftStore((s) => s.role);
  const seats = useMultiplayerDraftStore((s) => s.seats);
  const joined = useMultiplayerDraftStore((s) => s.joined);
  const total = useMultiplayerDraftStore((s) => s.total);
  const roomCode = useMultiplayerDraftStore((s) => s.roomCode);
  const seatIndex = useMultiplayerDraftStore((s) => s.seatIndex);
  const error = useMultiplayerDraftStore((s) => s.error);
  const kickPlayer = useMultiplayerDraftStore((s) => s.kickPlayer);
  const native = useMultiplayerDraftStore((s) => s.transport === "native");
  const view = useMultiplayerDraftStore((s) => s.view);
  const publishedSeats = view?.seats ?? NO_PUBLISHED_SEATS;
  const readings = useMultiplayerDraftStore((s) => s.nativeReadings);
  const replaceSeatWithBot = useMultiplayerDraftStore((s) => s.replaceSeatWithBot);

  const botFillEnabled = useDraftPodStore((s) => s.botFillEnabled);
  const toggleBotFill = useDraftPodStore((s) => s.toggleBotFill);
  const startDraft = useDraftPodStore((s) => s.startDraft);
  const config = useDraftPodStore((s) => s.config);
  const poolMode = useDraftPodStore((s) => s.poolMode);
  const setDraftMode = useDraftPodStore((s) => s.setDraftMode);
  const cubeForm = useDraftPodStore((s) => s.cubeForm);
  const allowedPodSizes = useDraftPodStore((s) => s.allowedPodSizes);
  const packDistribution = useDraftPodStore((s) => s.packDistribution);
  const packsPerPlayer = useDraftPodStore((s) => s.packsPerPlayer);
  const postDraftPlay = useDraftPodStore((s) => s.postDraftPlay);

  const isHost = role === "host";

  // Derive the lobby header and summary from the authoritative engine/session
  // view whenever published (all guests and native pods). Only a fresh P2P host
  // — whose local installation publishes no view until `startDraft` — falls
  // back to its own `draftPodStore` setup. Guests and native pods without a
  // view yet never read `draftPodStore.config`, which holds only host defaults.
  const banner = view !== null
    ? formatLobbyBanner(
        {
          kind: isPodDraftKind(view.kind) ? view.kind : null,
          sourceLabel: sourceLabelFromView(view, t),
          packCount: typeof view.pack_count === "number" && view.pack_count > 0 ? view.pack_count : null,
          distribution: view.distribution ?? null,
          policyGovernsPickTimer: !native,
          podPolicy: view.pod_policy ?? null,
          postDraftPlay: view.post_draft_play ?? null,
          tournamentFormat: view.tournament_format ?? null,
        },
        t,
      )
    : !native && isHost
      ? formatLobbyBanner(
          {
            kind: isPodDraftKind(config.kind) ? config.kind : null,
            sourceLabel: poolMode === "cube"
              ? cubeForm?.cubeName.trim() || t("podSetup.tabs.cube")
              : setDraftMode === "chaos"
                ? (config.setName || config.setCode
                    ? t("lobby.chaosSets", { sets: config.setName || config.setCode })
                    : t("podSetup.chaosPacks"))
                : config.setName || config.setCode || null,
            packCount: poolMode === "cube"
              ? (typeof cubeForm?.settings.pack_count === "number" && cubeForm.settings.pack_count > 0
                  ? cubeForm.settings.pack_count
                  : null)
              : (typeof packsPerPlayer === "number" && packsPerPlayer > 0 ? packsPerPlayer : null),
            distribution: packDistribution,
            policyGovernsPickTimer: true,
            podPolicy: config.podPolicy ?? null,
            postDraftPlay,
            tournamentFormat: config.tournamentFormat ?? null,
          },
          t,
        )
      : { subtitle: null, summaryItems: [] };
  const filledSeats = seats.filter((s) => s.display_name).length;
  // Will bot fill actually pad this pod? The host's checkbox is a REQUEST; this
  // is the answer, and the two are not the same value. Every distribution the
  // engine ships now seats bots — a shared-stack pod included, where
  // `resolve_shared_stack_bot_turns` drives the seat the reducer used to refuse
  // — so the only thing standing between the request and the answer is whether
  // the engine has published a procedure yet.
  //
  // `null` distribution — the procedure has not loaded — is the conservative
  // side deliberately: assume no padding, so Start stays gated on the humans'
  // own seat count and no empty seat is labelled "Bot" on a promise the engine
  // has not yet made. It fails CLOSED for both consumers, the `canStart` gate
  // below and `SeatCard`'s label.
  //
  // Read from the DISTRIBUTION the engine published, never from `config.kind`
  // and never from a `human_seats` scalar — that scalar is a per-kind constant
  // that merely correlates with the question anyone actually wants answered,
  // and `startDraftInner` carries the same rule for the same reason.
  const botFillPadsThePod = botFillEnabled && packDistribution !== null;
  // The engine publishes the exact legal seat counts for this procedure and
  // tournament format. No client-side floor or fallback: `null` disables the
  // button until the engine answers, while bot fill remains an explicit path
  // that pads the pod before draft creation.
  const p2pCanStart =
    !effectiveOffline
    && isHost
    && (botFillPadsThePod || (allowedPodSizes?.includes(filledSeats) ?? false));

  // A native pod: the start readiness the server publishes beside the admitted
  // view, out of the seats that view publishes. No lobby-event count, pod size
  // or bot-fill request stands in for it, and with no readings there is no
  // count and Start stays closed.
  const publishedCount = !native || readings === null
    ? null
    : t("lobby.seatsFilled", { current: readings.start.filled_seats.length, total: publishedSeats.length });
  const nativeCanStart =
    !effectiveOffline
    && isHost
    && readings?.start.start === "Admitted";
  const canStart = native ? nativeCanStart : p2pCanStart;
  // The refused-start key reads as the published filled count, and as nothing
  // while no readings are held; every other stored error goes through the one
  // mapping of stored error keys.
  const errorMessage = error === null
    ? null
    : native && error === DRAFT_START_SEATS_UNFILLED
      ? publishedCount
      : storedDraftErrorMessage(t, error);

  // Build a full 8-seat grid (pad with empty seats if the adapter
  // hasn't sent all seats yet)
  const displaySeats: SeatPublicView[] = [];
  if (native) {
    displaySeats.push(...publishedSeats);
  } else {
    for (let i = 0; i < (total || config.podSize); i++) {
      displaySeats.push(
        seats[i] ?? {
          seat_index: i,
          display_name: "",
          is_bot: false,
          connected: false,
          has_submitted_deck: false,
        },
      );
    }
  }

  // A native host may replace exactly the seats the server offers it.
  const replaceFor = (seat: SeatPublicView): SeatCardProps["replace"] => {
    if (!native || !isHost) return undefined;
    if (!(readings?.host_offers?.replace_seats.includes(seat.seat_index) ?? false)) return undefined;
    const name = seat.display_name || t("lobby.seatNumber", { number: seat.seat_index + 1 });
    return {
      label: t("hostControls.replaceWithBot", { name }),
      onReplace: () => replaceSeatWithBot(seat.seat_index),
    };
  };

  const handleStart = useCallback(async () => {
    await startDraft();
  }, [startDraft]);

  const handleCopyCode = useCallback(() => {
    if (roomCode) {
      void copyText(roomCode);
    }
  }, [roomCode]);

  return (
    <div className="flex flex-col gap-6">
      {/* Header */}
      <div className="flex items-center justify-between">
        <div>
          <h2 className="menu-display text-2xl text-white">{t("lobby.title")}</h2>
          {banner.subtitle && (
            <p className="mt-1 text-sm text-white/50">{banner.subtitle}</p>
          )}
          {banner.summaryItems.length > 0 && (
            <div className="mt-2 flex flex-wrap items-center gap-2">
              {banner.summaryItems.map((item) => (
                <span
                  key={item}
                  className="rounded-md border border-white/10 bg-white/5 px-2 py-0.5 text-xs text-white/60"
                >
                  {item}
                </span>
              ))}
            </div>
          )}
        </div>

        {/* Room code display */}
        {roomCode && (
          <button
            onClick={handleCopyCode}
            className="group flex flex-col items-end gap-0.5"
            title={t("lobby.copyRoomCodeTitle")}
          >
            <span className="text-xs text-white/40">{t("lobby.roomCode")}</span>
            <span className="font-mono text-lg font-bold tracking-wider text-emerald-300 transition-colors group-hover:text-emerald-200">
              {roomCode}
            </span>
            <span className="text-[10px] text-white/30 transition-colors group-hover:text-white/50">
              {t("lobby.clickToCopy")}
            </span>
          </button>
        )}
      </div>

      {/* Seat count */}
      {native ? (
        publishedCount !== null && (
          <div className="text-sm text-white/60">
            {publishedCount}
          </div>
        )
      ) : (
        <div className="text-sm text-white/60">
          {t("lobby.seatsFilled", {
            current: joined || filledSeats,
            total: total || config.podSize,
          })}
        </div>
      )}

      {/* Seat grid — 4x2 for 8 seats */}
      {(!native || displaySeats.length > 0) && (
        <div className="grid grid-cols-4 gap-3">
          {displaySeats.map((seat) => (
            <SeatCard
              key={seat.seat_index}
              seat={seat}
              isHost={isHost}
              isLocalSeat={seat.seat_index === seatIndex}
              botFillWillSeatBots={!native && botFillPadsThePod}
              canKick={!native && isHost && seat.seat_index !== 0}
              onKick={() => kickPlayer(seat.seat_index)}
              replace={replaceFor(seat)}
            />
          ))}
        </div>
      )}

      {/* Error display */}
      {effectiveOffline && (
        <div className="rounded-lg border border-amber-400/20 bg-amber-400/5 px-4 py-3 text-sm text-amber-100">
          {t("offline.unavailableDescription")}
        </div>
      )}

      {errorMessage && (
        <div className="rounded-lg border border-red-400/20 bg-red-400/5 px-4 py-3 text-sm text-red-300">
          {errorMessage}
        </div>
      )}

      {/* Host controls */}
      {isHost && (
        <div className="flex items-center gap-4">
          {/* Bot-fill toggle, rendered for EVERY procedure. It was once hidden
              for a shared-stack pod, on the correct reading of an engine that
              refused a bot seat there; that refusal is gone and a Winston pod
              now seats and drives a bot like any other, so hiding the control
              would be the mirror of the old defect — withholding a capability
              the engine does have. Nothing per-kind is asked here at all, which
              is why there is no predicate left to keep in step with
              `botFillPadsThePod`. A native pod has no bot fill: its host
              seats a bot by replacing a published seat. */}
          {!native && (
            <label className="flex cursor-pointer items-center gap-2 text-sm text-white/70">
              <input
                type="checkbox"
                checked={botFillEnabled}
                onChange={toggleBotFill}
                className="accent-emerald-400"
              />
              {t("lobby.fillWithBots")}
            </label>
          )}

          <div className="flex-1" />

          {/* Leave button */}
          <button
            onClick={onLeave}
            className={menuButtonClass({ tone: "red", size: "sm" })}
          >
            {t("lobby.leave")}
          </button>

          {/* Start Draft button */}
          <button
            onClick={handleStart}
            disabled={!canStart}
            className={menuButtonClass({
              tone: "emerald",
              size: "md",
              disabled: !canStart,
            })}
          >
            {t("lobby.startDraft")}
          </button>
        </div>
      )}

      {/* Guest controls */}
      {!isHost && (
        <div className="flex items-center gap-4">
          <p className="text-sm italic text-white/50">
            {t("lobby.waitingForHost")}
          </p>
          <div className="flex-1" />
          <button
            onClick={onLeave}
            className={menuButtonClass({ tone: "red", size: "sm" })}
          >
            {t("lobby.leave")}
          </button>
        </div>
      )}
    </div>
  );
}
