import { memo, useLayoutEffect, useMemo, useRef, type CSSProperties } from "react";
import { useTranslation } from "react-i18next";
import { shallow } from "zustand/shallow";

import type { GameObject, GameState, ObjectId, PermanentStatusView } from "../../adapter/types";
import { usePlayerId } from "../../hooks/usePlayerId";
import { useSpectatorMode } from "../../hooks/useSpectatorMode";
import { useGameStore } from "../../stores/gameStore";
import { getPlayerDisplayName, useMultiplayerStore } from "../../stores/multiplayerStore";
import type { BattlefieldCardDisplay } from "../../stores/preferencesStore";
import { MARKER_ART, type MarkerArt } from "../icons/markerArt";
import { toRoman } from "../../viewmodel/cardProps";
import { distinctSeatNames, joinSeatNames } from "../../viewmodel/seatList";
import { MarkerDetails } from "./MarkerDetails";
import { KEYWORD_STRIP_GEOMETRY } from "./tapGeometry";
import { watchStatusLane } from "./statusLaneLayout";
import { KEEP_TAP_SIZE } from "./useFitSeatZoom.ts";

interface PermanentStatusesProps {
  object: GameObject;
  memberIds?: readonly ObjectId[];
  display?: BattlefieldCardDisplay;
  nameFontSize?: string;
  ptInset?: string;
  keywordSize?: string;
}

// Grouped pills merge ordered subsets from several cards into one lane.
const GROUP_STATUS_ORDER = [
  "goaded", "suspected", "solved", "case", "phased", "ring", "unblockable", "paired", "level",
] as const;
type PermanentStatusKey = (typeof GROUP_STATUS_ORDER)[number];

const STATUS_KEYS: Record<PermanentStatusView["kind"], PermanentStatusKey> = {
  goaded: "goaded",
  suspected: "suspected",
  solved: "solved",
  case: "case",
  phased_out: "phased",
  ring_bearer: "ring",
  cant_be_blocked: "unblockable",
  paired: "paired",
  class_level: "level",
};

/** Statuses with an approved filled silhouette; the rest are line drawings. */
const STATUS_ART = {
  goaded: MARKER_ART.Goaded,
  suspected: MARKER_ART.Suspected,
  solved: MARKER_ART.SolvedCase,
  phased: MARKER_ART.PhasedOut,
  ring: MARKER_ART.RingBearer,
  paired: MARKER_ART.Paired,
} as const;

const STATUS_PATHS = {
  case: "M3 6h18v16H3ZM8 6V2h8v4M3 12h18",
  unblockable: "M2 12h20m-6-6 6 6-6 6M8 2v5m0 10v5",
  level: "M3 21h6v-6h6V9h6M13 3h8v8",
} as const;

interface StatusMember {
  id: ObjectId;
  /** Null denotes a face-down card; don't retain its hidden name. */
  name: string | null;
  position: number;
  rows: readonly PermanentStatusView[];
}

/** The engine's own data, not its wording: two seats can share a display name. */
function sameStatus(a: PermanentStatusView, b: PermanentStatusView) {
  return a.kind === "goaded" && b.kind === "goaded" ? shallow(a.players, b.players) : shallow(a, b);
}

function selectStatusMembers(objectId: ObjectId, name: string | null, memberIds?: readonly ObjectId[]) {
  const ids = memberIds ?? [objectId];
  let lastState: GameState | null | undefined;
  let lastMembers: StatusMember[] = [];
  return ({ gameState }: { gameState: GameState | null }) => {
    if (gameState === lastState) return lastMembers;
    lastState = gameState;
    const statuses = gameState?.derived?.battlefield_statuses;
    if (!statuses && !lastMembers.length) return lastMembers;
    const next: StatusMember[] = [];
    const positions = new Map<string | null, number>();
    for (const id of ids) {
      const member = gameState?.objects[id];
      const memberName = !memberIds ? name : member && (member.face_down ? null : member.name);
      if (memberName === undefined) continue;
      const position = (positions.get(memberName) ?? 0) + 1;
      positions.set(memberName, position);
      const rows = statuses?.[id];
      if (rows?.length) next.push({ id, name: memberName, position, rows });
    }
    if (next.length !== lastMembers.length || next.some((member, i) => {
      const before = lastMembers[i];
      return member.id !== before.id || member.name !== before.name || member.position !== before.position
        || member.rows.length !== before.rows.length
        || member.rows.some((row, j) => !sameStatus(row, before.rows[j]));
    })) lastMembers = next;
    return lastMembers;
  };
}

export const PermanentStatuses = memo(function PermanentStatuses({ object, memberIds, display, nameFontSize, ptInset, keywordSize }: PermanentStatusesProps) {
  const { t, i18n } = useTranslation("game");
  const viewerId = usePlayerId();
  const spectator = useSpectatorMode();
  // The store helper owns name fallback; subscribe for name-only updates.
  const playerNames = useMultiplayerStore((s) => s.playerNames);
  const name = object.face_down ? null : object.name;
  const selectMembers = useMemo(() => selectStatusMembers(object.id, name, memberIds), [object.id, name, memberIds]);
  const members = useGameStore(selectMembers);
  const membersByStatus = new Map<PermanentStatusKey, { member: StatusMember; row: PermanentStatusView }[]>();
  for (const member of members) {
    for (const row of member.rows) {
      const key = STATUS_KEYS[row.kind];
      const matching = membersByStatus.get(key);
      if (matching) matching.push({ member, row });
      else membersByStatus.set(key, [{ member, row }]);
    }
  }
  const laneRef = useRef<HTMLDivElement>(null);
  const hasStatuses = membersByStatus.size > 0;
  const ringName = membersByStatus.has("ring") ? t("markers.ringBearer") : null;
  const levels = membersByStatus.get("level");
  const firstLevel = levels?.[0].row;
  const level = firstLevel?.kind === "class_level" ? firstLevel.level : undefined;
  const mixedLevels = levels?.some(({ row }) => row.kind === "class_level" && row.level !== level);
  const levelName = levels ? mixedLevels ? t("markers.classLevels") : t("markers.classLevel", { level }) : "";
  const levelNumeral = !mixedLevels && level !== undefined ? toRoman(level) : "";
  const total = memberIds?.length ?? 1;
  const order = total > 1 ? GROUP_STATUS_ORDER : [...membersByStatus.keys()];
  const statusLayout = order.flatMap((key) => {
    const members = membersByStatus.get(key);
    return members ? [`${key}:${members.length < total ? members.length : ""}`] : [];
  }).join(" ");
  useLayoutEffect(() => {
    if (hasStatuses && laneRef.current) return watchStatusLane(laneRef.current);
  }, [hasStatuses]);
  useLayoutEffect(() => {
    const lane = laneRef.current;
    const paint = lane?.querySelector<HTMLElement>(".permanent-status-paint");
    const trigger = paint?.parentElement;
    if (!lane || !paint || !trigger) return;
    const pills = Array.from(paint.querySelectorAll<HTMLElement>(".permanent-status-pill"));
    const more = paint.querySelector<HTMLElement>(".permanent-status-more");
    const level = pills.find(pill => pill.querySelector(".permanent-status-level-numeral, .permanent-status-counted-numeral"));
    const ring = pills.find(pill => pill.classList.contains("permanent-status-ring"));
    const priority = ring ? [ring, ...pills.filter(pill => pill !== ring)] : pills;
    const dropOrder = more ? [...priority, more] : priority;
    const loneIcons = pills.filter(pill => pill !== level && !pill.querySelector(".permanent-status-count"));
    const fit = () => {
      const laneStyle = getComputedStyle(lane);
      const width = parseFloat(laneStyle.width);
      const height = parseFloat(laneStyle.height);
      // A hidden lane, or one a seat's trial size leaves no room, paints nothing. Keep the last fit: the seat is about to return
      // to it, and a press must find the trigger before the next measurement.
      if (!(width > 0 && height > 0)) return;
      delete paint.dataset.statusFit;
      paint.style.removeProperty("--status-paint-scale");
      trigger.style.removeProperty("width");
      trigger.style.removeProperty("height");
      for (const pill of pills) delete pill.dataset.statusFit;
      if (more) delete more.dataset.statusFit;

      // Measure intrinsic paint in local CSS units, before rotation. Only
      // children change presentation; the observed lane keeps its bounds.
      const measure = () => {
        const style = getComputedStyle(paint);
        return { width: parseFloat(style.width), height: parseFloat(style.height) };
      };
      const scaleToFit = (size = measure()) => Math.min(1, width / size.width, height / size.height);
      const textSize = parseFloat(getComputedStyle(trigger).fontSize);
      const wordsFitSize = display !== "art_crop" || parseFloat(laneStyle.fontSize) >= textSize;
      if (wordsFitSize && scaleToFit() === 1) return;

      for (const pill of pills) pill.dataset.statusFit = "mark";
      let size = measure();
      let scale = scaleToFit(size);
      if (level && scale < 1) {
        level.dataset.statusFit = "numeral";
        size = measure();
        scale = scaleToFit(size);
      }
      if (scale < 1) {
        const minScale = 4.5 / (textSize * (lane.currentCSSZoom || 1));
        if (scale < minScale) {
          paint.dataset.statusFit = "tight";
          size = measure();
          scale = scaleToFit(size);
        }
        // Drop +N before the lowest-priority pills. The highest-priority
        // pill takes whatever room the lane has.
        for (let i = dropOrder.length - 1; i > 0 && scale < minScale; i--) {
          dropOrder[i].dataset.statusFit = "hidden";
          size = measure();
          scale = scaleToFit(size);
        }
      }
      if (scale < 1) {
        // Scale paint without shrinking the trigger's touch slop or the lane.
        paint.style.setProperty("--status-paint-scale", String(scale));
        // In the lane's own units, so the trigger never waits for a measurement to follow its lane.
        trigger.style.width = `min(${size.width}px, 100cqw, 100cqh * ${size.width / size.height})`;
        trigger.style.height = `min(${size.height}px, 100cqh, 100cqw * ${size.height / size.width})`;
        return;
      }

      const tryFit = (pill: HTMLElement, mode?: "icon") => {
        const previous = pill.dataset.statusFit!;
        if (mode) pill.dataset.statusFit = mode;
        else delete pill.dataset.statusFit;
        if (scaleToFit() !== 1) pill.dataset.statusFit = previous;
      };
      // Spend spare width on whole words only after making room for every mark.
      if (wordsFitSize && priority.every(pill => pill.dataset.statusFit !== "hidden")) {
        for (const pill of priority) tryFit(pill);
      }
      for (const pill of loneIcons) if (pill.dataset.statusFit === "mark") tryFit(pill, "icon");
    };
    fit();
    const resize = new ResizeObserver(fit);
    resize.observe(lane);
    let live = true;
    void document.fonts?.ready.then(() => { if (live) fit(); });
    return () => {
      live = false;
      resize.disconnect();
    };
  }, [display, nameFontSize, ringName, levelName, levelNumeral, statusLayout, i18n.language]);
  if (!hasStatuses) return null;
  const names: Record<PermanentStatusKey, string> = {
    goaded: t("markers.goaded"),
    suspected: t("markers.suspected"),
    solved: t("markers.solved"),
    case: t("markers.unsolved"),
    phased: t("markers.phasedOut"),
    ring: ringName ?? "",
    unblockable: t("markers.unblockable"),
    paired: t("markers.paired"),
    level: levelName,
  };
  const memberDetail = (row: PermanentStatusView) => {
    switch (row.kind) {
      case "goaded": {
        const table = new Map([...playerNames.keys(), ...row.players].map((seat) => [seat,
          getPlayerDisplayName(seat, spectator ? undefined : viewerId, spectator ? "seat" : "opponent")]));
        const names = distinctSeatNames(row.players, table,
          (name, seat) => t("markers.playerAtSeat", { name, seat: seat + 1 }));
        return t("markers.goadedBy", { players: joinSeatNames(names, i18n.language) });
      }
      case "cant_be_blocked":
        return row.source_name ? t("preview.fromSource", { source: row.source_name }) : undefined;
      case "paired":
        return row.partner_name ?? t("card.faceDownName");
      case "class_level":
        return mixedLevels ? t("markers.classLevel", { level: row.level }) : undefined;
      case "suspected":
      case "solved":
      case "case":
      case "phased_out":
      case "ring_bearer":
        return undefined;
    }
  };
  const statuses = order.flatMap((key) => {
    const members = membersByStatus.get(key);
    if (!members) return [];
    const details = members.map(({ row }) => memberDetail(row));
    const mixed = members.length < total;
    const affected = mixed ? t("markers.affectedMembers", { count: members.length, total }) : undefined;
    // If the same status and attribution apply to everyone, show it like a
    // single card. Otherwise identify affected copies in stable fan order.
    const shared = members.length === total && members.every(({ row }) => sameStatus(row, members[0].row));
    return [{ key, name: names[key], count: mixed ? members.length : undefined, affected,
      details: shared ? details[0] : members.map(({ member: { id, name, position } }, index) => (
        <span className="block" key={id}>
          {t("markers.fanMember", { name: name ?? t("card.faceDownName"), position })}
          {details[index] && ` — ${details[index]}`}
        </span>
      )) }];
  });
  const cardName = object.face_down ? t("card.faceDownName") : object.name;
  const summaries = statuses.flatMap(({ name, affected }) => affected === undefined ? [] :
    [t("markers.statusWithAffected", { status: name, affected })]);
  const triggerLabel = summaries.length ? t("markers.statusesWithAffected", {
    name: cardName,
    statuses: joinSeatNames(summaries, i18n.language),
  }) : undefined;
  // Only the uncounted designation takes priority over other statuses.
  const ring = statuses.findIndex((status) => status.key === "ring" && status.count === undefined);
  const shown = statuses.length <= 3 ? statuses : ring < 2 ? statuses.slice(0, 2)
    : memberIds ? [statuses[0], statuses[ring]] : [statuses[ring], statuses[0]];
  const icon = (key: PermanentStatusKey) => {
    const art: MarkerArt | undefined = key in STATUS_ART ? STATUS_ART[key as keyof typeof STATUS_ART] : undefined;
    return (
      <svg aria-hidden="true" viewBox="0 0 24 24" className="permanent-status-icon h-[1em] w-[1em] shrink-0" fill={art ? "currentColor" : "none"} stroke={art ? "none" : "currentColor"} strokeWidth="2" strokeLinecap="round" strokeLinejoin="round">
        <path d={art ? art.path : STATUS_PATHS[key as keyof typeof STATUS_PATHS]} fillRule={art?.evenOdd ? "evenodd" : "nonzero"} />
      </svg>
    );
  };
  return (
    <div ref={laneRef} className="permanent-status-lane" data-status-display={display}
      style={{
        "--marker-zoom": KEEP_TAP_SIZE.zoom,
        "--status-name-font-size": nameFontSize,
        "--status-pt-inset": ptInset,
        "--status-keyword-size": keywordSize,
        "--status-keyword-inset": keywordSize ? `calc(${keywordSize} * ${1 - KEYWORD_STRIP_GEOMETRY.leftOverlap})` : undefined,
      } as CSSProperties}>
      <MarkerDetails
        kind="statuses"
        cardName={cardName}
        triggerLabel={triggerLabel}
        className="permanent-status-trigger relative flex w-max shrink-0 items-start"
        details={<ul className="m-0 grid list-none gap-2 p-0">
          {statuses.map((status) => (
            <li key={status.key} className="flex items-start gap-2">
              {icon(status.key)}
              <span className="min-w-0 break-words">
                {status.name}
                {status.affected && <span className="block text-slate-300">{status.affected}</span>}
                {status.details && <span className="block text-slate-300">{status.details}</span>}
              </span>
            </li>
          ))}
        </ul>}
      >
        <span className="permanent-status-paint flex w-max shrink-0 items-center gap-0.5">
          {shown.map((status) => {
            const numeral = status.key === "level" ? levelNumeral : "";
            const countText = status.count === undefined ? "" : `×${status.count}`;
            const levelPill = numeral && !countText;
            const paint = status.key === "ring" && !countText ? " permanent-status-ring" : levelPill ? " permanent-status-level" : "";
            return (
              <span key={status.key} data-permanent-status={status.key}
                className={`permanent-status-pill inline-flex flex-none items-center gap-0.5 rounded-full border border-amber-300/80 bg-slate-950 px-0.5 text-amber-100${paint}`}>
                {icon(status.key)}
                <span className="permanent-badge-text permanent-status-label">{status.name}</span>
                {numeral && <span className={`permanent-badge-text ${levelPill ? "permanent-status-level-numeral" : "permanent-status-counted-numeral"}`} aria-hidden="true">{numeral}</span>}
                {countText && <>{" "}<span className="permanent-badge-text permanent-status-count flex-none whitespace-nowrap font-bold tabular-nums" aria-hidden="true">{countText}</span></>}
              </span>
            );
          })}
          {statuses.length > shown.length && (
            <span className="permanent-status-more flex shrink-0 items-center rounded-full border border-slate-400 bg-slate-950 px-0.5 text-slate-100">
              <span className="permanent-badge-text">+{statuses.length - shown.length}</span>
            </span>
          )}
        </span>
      </MarkerDetails>
    </div>
  );
}, (before, after) =>
  before.display === after.display && before.nameFontSize === after.nameFontSize
  && before.ptInset === after.ptInset && before.keywordSize === after.keywordSize
  && before.object.id === after.object.id && before.object.name === after.object.name
  && before.object.face_down === after.object.face_down && shallow(before.memberIds, after.memberIds));
