import {
  useId,
  useState,
  type CSSProperties,
  type KeyboardEvent,
  type PointerEvent,
  type RefCallback,
} from "react";
import { useTranslation } from "react-i18next";

import { CardFoilImage } from "../../animation/cardVfx/CardFoilOverlay";
import { getCardImageSrcSetProps } from "../../card/cardImageSrcSet.ts";
import { CardSupportBadge } from "../CardSupportBadge";
import { useDraftCardFace } from "../DraftCardFace.tsx";
import type { WorkspaceCardEntryModel } from "./workspacePlacement";
import type {
  DraftWorkspaceDragController,
  TargetResolution,
  WorkspaceDragSource,
  WorkspaceDragPreviewImage,
} from "./useDraftWorkspaceDrag";

const STACK_EXPOSED_WIDTH_RATIO = 0.16;

export interface WorkspaceCardDragCapability {
  controller: DraftWorkspaceDragController;
  touchDragEnabled?: boolean;
  touchScrollEnabled?: boolean;
  /** The axis a touch scrolls along when it does not drag; a one-row strip scrolls sideways. */
  touchScrollAxis?: "x" | "y";
  makeSource(
    card: WorkspaceCardEntryModel,
    width: number,
    height: number,
    previewImage: WorkspaceDragPreviewImage,
  ): WorkspaceDragSource;
}

/**
 * How a card shows while its lifted copy is in the air: faded in its slot while
 * it is dragged, then invisible while the lifted copy flies onto it.
 */
export type WorkspaceCardLiftedPresentation = "ghost" | "hidden";

/** The card being lifted, and how its slot shows meanwhile. */
export interface WorkspaceLiftedSource {
  readonly instanceId: string;
  readonly presentation: WorkspaceCardLiftedPresentation;
}

export interface WorkspaceCardProps {
  card: WorkspaceCardEntryModel;
  stackIndex: number;
  interactionLocked?: boolean;
  registerCard?: RefCallback<HTMLButtonElement>;
  onHover?(card: WorkspaceCardEntryModel | null): void;
  onBlur?(): void;
  onActivate(card: WorkspaceCardEntryModel): void;
  onDoubleClick?(
    event: React.MouseEvent<HTMLButtonElement>,
    card: WorkspaceCardEntryModel,
  ): void;
  onKeyDown?(
    event: KeyboardEvent<HTMLButtonElement>,
    card: WorkspaceCardEntryModel,
  ): void;
  drag?: WorkspaceCardDragCapability;
  stackStyle?: CSSProperties;
  liftedPresentation?: WorkspaceCardLiftedPresentation;
}

/** Where a dragged card will land: a column, and its row when the board knows it. */
export interface WorkspaceDropPlaceholderTarget {
  readonly sourceInstanceId: string;
  readonly column: number;
  readonly row: number | null;
  /** The lifted drag this placeholder belongs to. */
  readonly token: number;
  /** The drop target this placeholder shows, as the drag controller resolved it. */
  readonly target: TargetResolution;
}

/**
 * The outlined gap a dragged card leaves where it will land, stacked like a card.
 * It names its drag and target, so a drop flies only to the placeholder of the
 * target it was released on.
 */
export function WorkspaceDropPlaceholder({ placeholder, stackIndex, placementStyle, registerElement }: {
  placeholder: WorkspaceDropPlaceholderTarget;
  stackIndex: number;
  placementStyle?: CSSProperties;
  registerElement?: RefCallback<HTMLElement>;
}) {
  return (
    <div
      ref={registerElement}
      aria-hidden="true"
      data-drop-placeholder={placeholder.sourceInstanceId}
      data-drop-placeholder-token={placeholder.token}
      data-drop-placeholder-zone={placeholder.target.zone}
      data-drop-placeholder-column={placeholder.target.column}
      data-drop-placeholder-row={placeholder.target.row ?? ""}
      className="pointer-events-none relative min-w-0"
      style={placementStyle ?? { marginTop: stackIndex === 0 ? undefined : "-123.3442622951%" }}
    >
      <span className="draft-drop-placeholder block aspect-[488/680] w-full" />
    </div>
  );
}

export function WorkspaceCard({
  card,
  stackIndex,
  interactionLocked = false,
  registerCard,
  onHover,
  onBlur,
  onActivate,
  onDoubleClick,
  onKeyDown,
  drag,
  stackStyle,
  liftedPresentation,
}: WorkspaceCardProps) {
  const { t } = useTranslation("draft");
  const { src, rungs, displayName, hasAlternateFace, toggleFace, advanceFailedSource, ownerFace } = useDraftCardFace(
    card.image.cardName,
    card.image.sourcePrinting,
    card.image.printing,
  );
  const [hoverRevealed, setHoverRevealed] = useState(false);
  const supportBadgeId = useId();
  const updateHoverReveal = (event: PointerEvent<HTMLButtonElement>) => {
    if (event.pointerType === "touch") return;
    const rect = event.currentTarget.getBoundingClientRect();
    setHoverRevealed(event.clientY - rect.top <= rect.width * STACK_EXPOSED_WIDTH_RATIO);
  };

  return (
    <div
      // While hidden for a landing the card keeps its slot's geometry (the
      // workspace measures it), but it takes no pointer input anywhere in its
      // subtree: a click there reaches whatever is beneath, never this card.
      className={`relative min-w-0 ${hoverRevealed ? "z-10" : ""} ${liftedPresentation === "ghost" ? "opacity-35" : liftedPresentation === "hidden" ? "pointer-events-none opacity-0 [&_*]:pointer-events-none!" : ""}`}
      style={stackStyle ?? { marginTop: stackIndex === 0 ? undefined : "-123.3442622951%" }}
      data-instance-id={card.instanceId}
      data-lifted-source={liftedPresentation}
    >
      <button
        ref={registerCard}
        type="button"
        disabled={interactionLocked}
        className={`${ownerFace ? "relative " : ""}block w-full overflow-hidden rounded-md bg-neutral-900 text-left shadow-lg focus-visible:z-10 focus-visible:outline-2 focus-visible:outline-amber-300 ${drag?.touchDragEnabled ? drag.touchScrollEnabled ? drag.touchScrollAxis === "x" ? "touch-pan-x" : "touch-pan-y" : "touch-none" : ""}`}
        aria-label={t("workspace.card.inspect", { card: card.name })}
        aria-describedby={supportBadgeId}
        onMouseEnter={() => onHover?.(card)}
        onMouseLeave={() => {
          setHoverRevealed(false);
          onHover?.(null);
        }}
        onFocus={() => onHover?.(card)}
        onBlur={() => onBlur?.()}
        onClick={(event) => {
          const pointerEvent = event.nativeEvent as MouseEvent & { pointerId?: number; pointerType?: string };
          if (drag?.controller.consumeCompatibilityActivation({
            kind: "click",
            detail: event.detail,
            pointerId: pointerEvent.pointerId ?? null,
            ...(pointerEvent.pointerType === undefined ? {} : { pointerType: pointerEvent.pointerType }),
            surface: "workspace",
            sourceInstanceId: card.instanceId,
          })) return;
          onActivate(card);
        }}
        onDoubleClick={(event) => {
          const pointerEvent = event.nativeEvent as MouseEvent & { pointerId?: number; pointerType?: string };
          if (drag?.controller.consumeCompatibilityActivation({
            kind: "double-click",
            detail: event.detail,
            pointerId: pointerEvent.pointerId ?? null,
            ...(pointerEvent.pointerType === undefined ? {} : { pointerType: pointerEvent.pointerType }),
            surface: "workspace",
            sourceInstanceId: card.instanceId,
          })) return;
          onDoubleClick?.(event, card);
        }}
        onKeyDown={(event) => onKeyDown?.(event, card)}
        onPointerDown={(event) => {
          if (drag !== undefined) {
            const rect = event.currentTarget.getBoundingClientRect();
            const source = drag.makeSource(card, rect.width, rect.height, { src, alt: displayName });
            if (drag.touchDragEnabled) {
              drag.controller.handleWorkspacePointerDown(event, source, true);
            } else {
              drag.controller.handleWorkspacePointerDown(event, source);
            }
          }
        }}
        onPointerEnter={updateHoverReveal}
        onPointerMove={(event) => {
          // A lifted card's moves belong to the drag alone.
          if (liftedPresentation === undefined) updateHoverReveal(event);
          drag?.controller.handlePointerMove(event);
        }}
        onPointerUp={drag?.controller.handlePointerUp}
        onPointerCancel={drag?.controller.handlePointerCancel}
        onLostPointerCapture={drag?.controller.handleLostPointerCapture}
      >
        {src === null ? (
          <span role="img" aria-label={displayName} className="flex aspect-[488/680] items-start px-2 py-1 text-xs text-white/80">
            {card.name}
          </span>
        ) : (
          <CardFoilImage
            key={src}
            ownerFace={ownerFace}
            src={src}
            {...getCardImageSrcSetProps(src, rungs)}
            alt={displayName}
            draggable={card.image.draggable}
            className="aspect-[488/680] w-full object-cover"
            onError={(event) => {
              const failedSrc = event.currentTarget.getAttribute("src");
              if (failedSrc !== null) advanceFailedSource?.(failedSrc);
            }}
          />
        )}
        <CardSupportBadge cardName={card.image.cardName} id={supportBadgeId} />
      </button>
      {hasAlternateFace && (
        <button
          type="button"
          disabled={interactionLocked}
          aria-label={`Show other face of ${card.name}`}
          data-card-face-toggle
          className="absolute -right-2 -top-2 rounded bg-black/70 px-1.5 py-1 text-xs text-white hover:bg-black focus-visible:outline-2 focus-visible:outline-amber-300"
          onClick={(event) => {
            event.preventDefault();
            event.stopPropagation();
            toggleFace();
          }}
          onPointerDown={(event) => event.stopPropagation()}
        >
          ↻
        </button>
      )}
    </div>
  );
}
