import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay.tsx";
import { AbilityChoiceRing } from "../card/AbilityChoiceRing.tsx";
import { useCallback, useMemo } from "react";
import { useTranslation } from "react-i18next";

import type { GameObject, PlayerId } from "../../adapter/types.ts";
import { dispatchAction } from "../../game/dispatch.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { useIsCompactHeight } from "../../hooks/useIsCompactHeight.ts";
import { useCanActForWaitingState } from "../../hooks/usePlayerId.ts";
import { useStateDisplay } from "../../hooks/useStateDisplay.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useUiStore } from "../../stores/uiStore.ts";
import { cardImageLookup, ownerPrintedRefOf, printingComparison } from "../../services/cardImageLookup.ts";
import {
  collectObjectActions,
  deriveActivationAffordances,
  resolveObjectActivation,
} from "../../viewmodel/cardActionChoice.ts";
import { RichLabel } from "../mana/RichLabel.tsx";
import { GameplayTooltip } from "../ui/GameplayTooltip.tsx";

/** Emblem chips are deliberately rendered well below card size (Arena-style):
 *  they never compete with real permanents for board space. Scales the shared
 *  `--art-crop-w/h` vars set by the support container. */
const EMBLEM_CHIP_SCALE = 0.62;

interface CommandZoneProps {
  playerId: PlayerId;
}

interface GroupedEmblem {
  description: string;
  sourceName: string | null;
  /**
   * EVERY emblem in the group, in command-zone order — never a lone
   * representative plus a tally.
   *
   * CR 114.1: an emblem is a marker representing its OWN object; CR 114.4: its
   * abilities function in the command zone. `legalActionsByObject` is keyed by
   * exact object id, so a group that remembered only a representative could ask
   * the activation authority about one id while the engine had published the
   * legal action against a sibling — the chip rendered inert and the action was
   * unreachable. The stack is a DISPLAY grouping; activation identity stays
   * per-object. `.length` is the display count.
   */
  members: GameObject[];
}

/** The emblem's granted rules text ("what it does"). The engine attaches it to
 *  the produced ability definition's `description` — a static for static
 *  emblems, the first trigger for triggered emblems, and the activated ability
 *  for activatable emblems (the Momir Basic `{X}, Discard a card: …` emblem,
 *  CR 114.4) — so pull from all three definition lists. Falls back to the
 *  generic "Emblem" label only when no text is available. */
function descriptionOf(emblem: GameObject, fallback: string): string {
  const descriptionsOf = (defs: unknown[] | undefined): string[] =>
    ((defs as Array<{ description?: string }> | undefined) ?? [])
      .map((def) => def.description)
      .filter((desc): desc is string => Boolean(desc));

  const parts = [
    ...descriptionsOf(emblem.static_definitions),
    ...descriptionsOf(emblem.trigger_definitions),
    ...descriptionsOf(emblem.abilities),
  ];
  return parts.join("; ") || fallback;
}

/** Display grouping only; source printing participates exactly when enabled. */
function groupEmblems(
  emblems: readonly GameObject[],
  fallback: string,
  showOwnerPrintings: boolean,
): GroupedEmblem[] {
  const byKey = new Map<string, GroupedEmblem>();
  for (const emblem of emblems) {
    const desc = descriptionOf(emblem, fallback);
    const sourceName = emblem.emblem_source?.name ?? null;
    const legacyKey = `${sourceName ?? ""}|${desc}`;
    let key = legacyKey;
    if (showOwnerPrintings) {
      const lookup = cardImageLookup(emblem);
      const p = lookup.ownerPrinting;
      const ref = ownerPrintedRefOf(lookup);
      const ownerArtKey = printingComparison(p, ref);
      key = JSON.stringify([legacyKey, ownerArtKey]);
    }
    const existing = byKey.get(key);
    if (existing) {
      // Activation remains reachable on every member, not just the image representative.
      existing.members.push(emblem);
    } else {
      byKey.set(key, { description: desc, sourceName, members: [emblem] });
    }
  }
  return [...byKey.values()];
}

/**
 * Renders emblems in the command zone as a compact horizontal strip.
 * Identical emblems are stacked with a count badge (CR 114).
 */
export function CommandZone({ playerId }: CommandZoneProps) {
  const { t } = useTranslation("game");
  const gameState = useGameStore((s) => s.gameState);
  const showOwnerPrintings = usePreferencesStore((s) => s.showOwnerPrintings);

  const groups = useMemo(() => {
    if (!gameState) return [];

    const commandZoneIds = gameState.command_zone ?? [];
    const emblems: GameObject[] = commandZoneIds
      .map((id) => gameState.objects[id])
      .filter(
        (obj): obj is GameObject =>
          obj != null && obj.is_emblem === true && obj.controller === playerId,
      );

    return groupEmblems(emblems, t("zone.emblemFallback"), showOwnerPrintings);
  }, [gameState, playerId, t, showOwnerPrintings]);

  if (groups.length === 0) return null;

  return (
    <div className="flex items-center gap-1.5">
      {groups.map((group) => (
        <EmblemCard key={group.members[0].id} group={group} label={t("zone.emblem")} />
      ))}
    </div>
  );
}

/**
 * Renders an emblem as a small Arena-style chip — deliberately well below card
 * size — that shows the source's art crop (the planeswalker/spell that created
 * it), an "Emblem" ribbon, and a stack count. An emblem has no art of its own
 * (CR 114.5: it is neither a card nor a permanent), so the art is resolved from
 * the engine-provided `emblem_source` provenance via the normal card-image
 * pipeline. When no source art is available, falls back to a gold emblem seal
 * showing the granted-ability text. The full source + effect text is always
 * available on hover.
 */
function EmblemCard({ group, label }: { group: GroupedEmblem; label: string }) {
  const isCompactHeight = useIsCompactHeight();
  // DISPLAY identity only. Source name and rules text are group-invariant;
  // captured source-printing values are also invariant when owner art is enabled.
  // Off mode intentionally keeps the legacy source/effect grouping. Activation
  // identity is always resolved per-object below, never from this representative.
  const emblem = group.members[0];
  const imageLookup = cardImageLookup(emblem);
  const { src: artSrc, advanceFailedSource, ownerFace } = useCardImage(imageLookup.name, {
    size: "art_crop",
    faceIndex: imageLookup.faceIndex,
    oracleId: imageLookup.oracleId,
    faceName: imageLookup.faceName,
    ownerPrinting: imageLookup.ownerPrinting,
  });

  // CR 114.4 + CR 602.1: an emblem can carry an activated ability (the Momir
  // Basic `{X}, Discard a card: …` emblem). The engine maps each legal
  // `ActivateAbility` to its source via `GameAction::source_object()` and
  // surfaces it in `legalActionsByObject` only when activation is legal now
  // (sorcery speed, the controller's priority, once each turn). The chip is
  // therefore clickable exactly when the engine reports a live action for it —
  // no client-side legality inference. Static/triggered emblems never report
  // actions here, so they stay display-only as before.
  const legalActionsByObject = useGameStore((s) => s.legalActionsByObject);
  const waitingFor = useGameStore((s) => s.waitingFor);
  const objects = useGameStore((s) => s.gameState?.objects);
  const canActForWaitingState = useCanActForWaitingState();
  const { priorityPauseLit } = useStateDisplay();
  const setPendingAbilityChoice = useUiStore((s) => s.setPendingAbilityChoice);
  // THE single authority. `emblemActions.length > 0` had NEITHER a WaitingFor
  // gate nor a seat gate, so an opponent's chip was clickable from this viewer's
  // seat (D4); membership in the shared sets closes both at once.
  const affordances = useMemo(
    () =>
      deriveActivationAffordances(waitingFor, canActForWaitingState, legalActionsByObject, objects),
    [waitingFor, canActForWaitingState, legalActionsByObject, objects],
  );
  // WHICH id the authority is asked about — not a second decision site. CR
  // 114.1: each emblem is its own object, and `legalActionsByObject` is keyed by
  // exact id, so a display group must offer whichever MEMBER the shared sets
  // name. Asking about the representative alone hid a legal action whenever the
  // engine published it against a sibling. `find` takes the first offered
  // member, so one chip can never dispatch twice; class-general for any group
  // size and any member position.
  const activeMember =
    group.members.find(
      (member) =>
        affordances.activatableObjectIds.has(member.id)
        || affordances.manaTappableObjectIds.has(member.id),
    ) ?? null;
  const isActivatable = activeMember !== null;

  const handleActivate = useCallback(() => {
    // Re-checked rather than assumed: the DOM only wires this when a member is
    // offered, and `activeMember` is the one id this chip may act on.
    if (!activeMember) return;
    // #506 stays where it always was — inside the authority. The bucket is read
    // at click, so this chip keeps no per-render projection of its own.
    const verdict = resolveObjectActivation(
      collectObjectActions(useGameStore.getState().legalActionsByObject, activeMember.id),
      activeMember,
      affordances,
      activeMember.id,
    );
    switch (verdict.kind) {
      case "dispatch":
        dispatchAction(verdict.action);
        return;
      case "choose":
        setPendingAbilityChoice({ objectId: activeMember.id, actions: verdict.actions });
        return;
      case "none":
        // Reachable only through the render→click staleness window: the chip's
        // ring was painted from a bucket this click no longer sees. Doing
        // nothing is correct, and is exactly what the old if/else chain did.
        return;
      default: {
        // CLAUDE.md "exhaustive match without wildcard fallbacks": a new
        // ObjectActivation variant is a compile error here, never a silent drop.
        const _exhaustive: never = verdict;
        return _exhaustive;
      }
    }
  }, [activeMember, affordances, setPendingAbilityChoice]);

  return (
    <div
      // `hover:z-50` lifts the chip above later DOM siblings (the commander
      // column) within the support column so its tooltip paints on top.
      className={`group relative select-none drop-shadow-[0_3px_5px_rgba(0,0,0,0.6)] hover:z-50 ${
        isActivatable
          ? `command-emblem-action cursor-pointer rounded-[6px] ${priorityPauseLit ? "ring-1 ring-amber-300/70 hover:ring-2 hover:ring-amber-200" : ""}`
          : ""
      }`}
      style={{
        width: `calc(var(--art-crop-w) * ${EMBLEM_CHIP_SCALE})`,
        height: `calc(var(--art-crop-h) * ${EMBLEM_CHIP_SCALE})`,
      }}
      data-testid="emblem-card"
      data-object-id={activeMember?.id}
      data-grouped-ids={group.members.map((member) => member.id).join(" ")}
      data-activatable={isActivatable || undefined}
      role={isActivatable ? "button" : undefined}
      tabIndex={isActivatable ? 0 : undefined}
      onClick={isActivatable ? handleActivate : undefined}
      onKeyDown={
        isActivatable
          ? (e) => {
              if (e.key === "Enter" || e.key === " ") {
                e.preventDefault();
                handleActivate();
              }
            }
          : undefined
      }
    >
      <AbilityChoiceRing
        objectId={activeMember?.id}
        coveredIds={group.members.map((member) => member.id)}
        radiusClass="rounded-[6px]"
      />
      {/* No-delay custom hover tooltip — the chip is too small to show "where
          it came from" and "what it does" inline. A tap on an activatable chip
          activates it, so only an inert chip opens its tooltip on a tap. */}
      <GameplayTooltip touch={isActivatable ? "ignore" : "toggle"}>
        <span className="font-semibold text-amber-200">
          {label}
          {group.sourceName ? ` — ${group.sourceName}` : ""}
        </span>
        {/* Interpolate `{X}`/`{1}`/`{R}`/`{T}` etc. into Scryfall SVG symbols
            (RichLabel → ManaSymbol) so the emblem's `{X}, Discard a card: …`
            rules text reads like printed card text instead of raw braces. */}
        <RichLabel
          text={group.description}
          size="xs"
          className="mt-0.5 block text-slate-200"
        />
      </GameplayTooltip>
      {/* Outer black border + gold inlay so the chip reads as an emblem even
          over arbitrary source art. */}
      <div className="absolute inset-0 rounded-[5px] border border-black bg-[#151515] p-[2px]">
        <div className="relative h-full w-full overflow-hidden rounded-[3px] border border-amber-500/40 bg-gradient-to-b from-amber-700 via-amber-900 to-stone-950">
          {artSrc ? (
            <CardFoilImage
              ownerFace={ownerFace}
              foilObjectId={emblem.id}
              src={artSrc}
              alt={group.sourceName ?? label}
              draggable={false}
              className="absolute inset-0 h-full w-full object-cover"
              onError={() => advanceFailedSource?.(artSrc)}
            />
          ) : (
            // Fallback: gold emblem seal + effect text when source art is absent.
            <div className="absolute inset-0 flex items-center justify-center">
              <span
                aria-hidden="true"
                className="absolute font-black leading-none text-amber-400/25"
                style={{ fontSize: "calc(var(--art-crop-h) * 0.4)" }}
              >
                ✦
              </span>
              <RichLabel
                text={group.description}
                size="xs"
                className={`game-scaled-chrome relative z-10 px-1 text-center leading-tight text-amber-50/90 drop-shadow-[0_1px_1px_rgba(0,0,0,0.9)] ${
                  isCompactHeight ? "line-clamp-2 text-[6px]" : "line-clamp-3 text-[7px]"
                }`}
              />
            </div>
          )}

          {/* "Emblem" ribbon along the bottom — always visible so the chip is
              identifiable regardless of the underlying art. */}
          <div className="game-scaled-chrome absolute inset-x-0 bottom-0 z-10 bg-gradient-to-t from-black/85 via-black/60 to-transparent px-1 pb-[2px] pt-[6px]">
            <span
              className={`flex items-center gap-[2px] font-extrabold uppercase leading-none tracking-wide text-amber-300 drop-shadow-[0_1px_1px_rgba(0,0,0,0.9)] ${
                isCompactHeight ? "text-[6px]" : "text-[7.5px]"
              }`}
            >
              <span aria-hidden="true">✦</span>
              {label}
            </span>
          </div>
        </div>
      </div>

      {/* Count badge (CR 114: identical emblems stacked). The count is now the
          retained member list's length rather than a separate tally, so it
          cannot drift from the ids the chip can actually act on. */}
      {group.members.length > 1 && (
        <div
          className={`game-scaled-chrome absolute -bottom-[3px] -right-[3px] z-20 inline-flex items-center justify-center rounded-full border border-black/80 bg-amber-600 px-1 font-bold text-black shadow-[0_2px_4px_rgba(0,0,0,0.8)] ${
            isCompactHeight ? "h-3.5 min-w-3.5 text-[8px]" : "h-4 min-w-4 text-[9px]"
          }`}
        >
          ×{group.members.length}
        </div>
      )}
    </div>
  );
}
