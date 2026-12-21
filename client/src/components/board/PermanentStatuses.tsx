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
import { joinSeatNames } from "../../viewmodel/seatList";
import { MarkerDetails } from "./MarkerDetails";
import { KEYWORD_STRIP_GEOMETRY } from "./tapGeometry";
import { watchStatusLane } from "./statusLaneLayout";
import { KEEP_TAP_SIZE } from "./useFitSeatZoom.ts";

interface PermanentStatusesProps {
  object: GameObject;
  memberIds?: readonly ObjectId[];
  display?: BattlefieldCardDisplay;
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
        || member.rows.some((row, j) => {
          const oldRow = before.rows[j];
          return row.kind === "goaded" && oldRow.kind === "goaded"
            ? !shallow(row.players, oldRow.players)
            : !shallow(row, oldRow);
        });
    })) lastMembers = next;
    return lastMembers;
  };
}

export const PermanentStatuses = memo(function PermanentStatuses({ object, memberIds, display, ptInset, keywordSize }: PermanentStatusesProps) {
  const { t, i18n } = useTranslation("game");
  const viewerId = usePlayerId();
  const spectator = useSpectatorMode();
  // The store helper owns name fallback; subscribe for name-only updates.
  useMultiplayerStore((s) => s.playerNames);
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
  const statusCount = membersByStatus.size;
  const hasStatuses = statusCount > 0;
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
    const ring = lane?.querySelector<HTMLElement>(".permanent-status-ring");
    const ringLabel = ring?.querySelector<HTMLElement>(".permanent-status-label");
    const levelPill = lane?.querySelector<HTMLElement>(".permanent-status-level");
    const levelLabel = levelPill?.querySelector<HTMLElement>(".permanent-status-label");
    const numeral = levelPill?.querySelector<HTMLElement>(".permanent-status-level-numeral");
    if (!lane) return;
    const counted = Array.from(lane.querySelectorAll<HTMLElement>(".permanent-status-counted"), (pill) => ({
      pill,
      label: pill.querySelector<HTMLElement>(".permanent-status-label")!,
      numeral: pill.querySelector<HTMLElement>(".permanent-status-counted-numeral"),
      count: pill.querySelector<HTMLElement>(".permanent-status-count")!,
    }));
    if (!ring && !levelPill && !counted.length) {
      delete lane.dataset.ringFit;
      delete lane.dataset.levelFit;
      lane.style.removeProperty("--status-count-scale");
      return;
    }
    const fits = (pill: HTMLElement, label: HTMLElement) => {
      const left = (pill.parentElement?.offsetLeft ?? 0) + pill.offsetLeft;
      return label.scrollWidth <= label.clientWidth && pill.offsetHeight <= lane.clientHeight
        && left >= 0 && left + pill.offsetWidth <= lane.clientWidth;
    };
    const countScale = (pills: typeof counted, glyph = false) => {
      // Allow rounding at full size; keep extra room only when scaling.
      const axisScale = (available: number, content: number) =>
        content <= available + 0.1 ? 1 : (available - 0.25) / content;
      const laneStyle = getComputedStyle(lane);
      let scale = 1;
      for (const { pill, numeral, count } of pills) {
        const box = getComputedStyle(pill);
        const text = getComputedStyle(count);
        const width = parseFloat(glyph ? laneStyle.width : box.width)
          - parseFloat(box.paddingLeft) - parseFloat(box.paddingRight)
          - parseFloat(box.borderLeftWidth) - parseFloat(box.borderRightWidth);
        const height = parseFloat(laneStyle.height)
          - parseFloat(box.paddingTop) - parseFloat(box.paddingBottom)
          - parseFloat(box.borderTopWidth) - parseFloat(box.borderBottomWidth);
        const markWidth = numeral ? parseFloat(getComputedStyle(numeral).width) : parseFloat(box.fontSize);
        const contentWidth = parseFloat(text.width) + (glyph ? 0 : markWidth + parseFloat(box.columnGap));
        scale = Math.min(scale, axisScale(width, contentWidth), axisScale(height, parseFloat(text.height)));
      }
      return Math.max(0, scale);
    };
    const fit = () => {
      delete lane.dataset.levelFit;
      delete lane.dataset.ringFit;
      lane.style.removeProperty("--status-count-scale");
      for (const { pill } of counted) delete pill.dataset.statusCountFit;
      if (ring && ringLabel) {
        if (!fits(ring, ringLabel)) {
          lane.dataset.ringFit = "compact";
          if (!fits(ring, ringLabel)) lane.dataset.ringFit = "glyph";
        }
      }
      // Ring priority can hide other pills. Where the lane itself hides
      // labels, replace the Class icon with the numeral.
      if (levelPill?.offsetHeight && levelLabel && numeral) {
        if (!levelLabel.offsetHeight) {
          lane.dataset.levelFit = "glyph";
        } else if (!fits(levelPill, levelLabel)) {
          lane.dataset.levelFit = "compact";
          if (!fits(levelPill, numeral) || levelPill.scrollWidth > levelPill.clientWidth) lane.dataset.levelFit = "glyph";
        }
      }
      if (!counted.length) return;
      const visible = counted.filter(({ pill }) => pill.offsetHeight > 0);
      const compact = visible.filter(({ pill, label }) =>
        !label.offsetHeight || !fits(pill, label) || pill.scrollWidth > pill.clientWidth);
      for (const { pill } of compact) pill.dataset.statusCountFit = "compact";
      if (!compact.length) return;
      let scale = countScale(compact);
      if (scale === 1) return;

      // Once any icon/count pair needs scaling, give up all counted labels
      // before sharing the tightest available scale across the lane.
      if (compact.length !== visible.length) {
        for (const { pill } of visible) pill.dataset.statusCountFit = "compact";
        scale = countScale(visible);
        if (scale === 1) return;
      }
      const { pill: first, numeral: firstNumeral } = visible[0];
      if (visible.length === 1 && !firstNumeral && Array.from(first.parentElement!.children)
        .every((sibling) => sibling === first || !sibling.getClientRects().length)) {
        first.dataset.statusCountFit = "glyph";
        scale = countScale(visible, true);
      } else {
        for (const { pill } of visible) pill.dataset.statusCountFit = "scaled";
      }
      lane.style.setProperty("--status-count-scale", String(scale));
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
  }, [ringName, levelName, levelNumeral, statusLayout, i18n.language]);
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
        const names = row.players.map((seat) =>
          getPlayerDisplayName(seat, spectator ? undefined : viewerId, spectator ? "seat" : "opponent"));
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
    const shared = members.length === total && details.every((detail) => detail === details[0]);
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
        "--status-pt-inset": ptInset,
        "--status-keyword-size": keywordSize,
        "--status-keyword-inset": keywordSize ? `calc(${keywordSize} * ${1 - KEYWORD_STRIP_GEOMETRY.leftOverlap})` : undefined,
      } as CSSProperties}>
      <MarkerDetails
        kind="statuses"
        cardName={cardName}
        triggerLabel={triggerLabel}
        className="permanent-status-trigger relative flex max-h-full max-w-full items-center justify-center gap-0.5"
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
        {shown.map((status) => {
          const numeral = status.key === "level" ? levelNumeral : "";
          const countText = status.count === undefined ? "" : `×${status.count}`;
          const levelPill = numeral && !countText;
          const paint = status.key === "ring" && !countText ? " permanent-status-ring" : levelPill ? " permanent-status-level" : "";
          return (
            <span key={status.key} data-permanent-status={status.key}
              className={`permanent-status-pill inline-flex min-w-0 max-w-full items-center gap-0.5 overflow-hidden rounded-full border border-amber-300/80 bg-slate-950 px-0.5 leading-none text-amber-100${paint}${countText ? " permanent-status-counted" : ""}`}
              style={levelPill ? { "--status-level-length": numeral.length } as CSSProperties : undefined}>
              {icon(status.key)}
              <span className="permanent-status-label">{status.name}</span>
              {numeral && <span className={levelPill ? "permanent-status-level-numeral" : "permanent-status-counted-numeral"} aria-hidden="true">{numeral}</span>}
              {countText && <>{" "}<span className="permanent-status-count flex-none whitespace-nowrap font-bold tabular-nums" aria-hidden="true">{countText}</span></>}
            </span>
          );
        })}
        {statuses.length > shown.length && <span className="permanent-status-more shrink-0 rounded-full border border-slate-400 bg-slate-950 px-0.5 text-slate-100">+{statuses.length - shown.length}</span>}
      </MarkerDetails>
    </div>
  );
}, (before, after) =>
  before.display === after.display && before.ptInset === after.ptInset && before.keywordSize === after.keywordSize
  && before.object.id === after.object.id && before.object.name === after.object.name
  && before.object.face_down === after.object.face_down && shallow(before.memberIds, after.memberIds));
