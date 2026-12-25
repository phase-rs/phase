import { useTranslation } from "react-i18next";

import type { ObjectId, PlayerId } from "../../adapter/types.ts";
import { useOwnSeat } from "../../hooks/usePlayerId.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { getPlayerDisplayName } from "../../stores/multiplayerStore.ts";
import { DialogShell } from "../modal/DialogShell.tsx";
import { DialogAttachmentCard } from "./DialogAttachmentCard.tsx";

/** What's enchanted/equipped/fortified — used for the dialog title text and
 *  to disambiguate the eyebrow ("Enchantments on Player" vs "Attached to").
 *  A discriminated union so the wiring is clean for both player-host (Aura
 *  on player, CR 303.4f) and object-host (Aura/Equipment/Fortification on
 *  permanent, CR 301.5 / 303.4 / 301.6) cases — the latter is what
 *  `<PermanentCard>` will adopt as its >=2-attachments expand affordance. */
export type AttachmentHost =
  | { type: "player"; playerId: PlayerId }
  | { type: "object"; objectId: ObjectId };

interface Props {
  isOpen: boolean;
  onClose: () => void;
  host: AttachmentHost;
  attachmentIds: readonly ObjectId[];
}

// 220px wide hits the readability threshold for Scryfall normal images —
// oracle text legible without zooming. Two cards fit per row in a max-w-3xl
// dialog (~768px) with chrome.
const ATTACHMENT_W_PX = 220;

/**
 * Modal listing every permanent attached to a host (player for Aura
 * curses, or object for creature/planeswalker/battle attachments). The
 * host itself is identified by the dialog header (eyebrow + title) — no
 * separate visual pane, since the cards are what the player came to read.
 *
 * Each attachment renders through `<DialogAttachmentCard>` (full Scryfall
 * normal image, click-forwards target select / activation, counter
 * overlay). Wraps to additional rows as needed; the DialogShell body
 * scrolls when N is large.
 *
 * Used for player-attached Aura clusters today and structured to take
 * object hosts as well — the discriminated `host` union picks the right
 * eyebrow text without forcing callers to assemble it.
 */
export function AttachmentsDialog({ isOpen, onClose, host, attachmentIds }: Props) {
  const { t } = useTranslation("game");
  const hostName = useHostName(host);

  if (!isOpen) return null;

  const eyebrow = host.type === "player"
    ? t("attachments.enchantmentsOnPlayer")
    : t("attachments.attachedTo");
  const title = hostName;
  const subtitle = t("attachments.attachedCount", { count: attachmentIds.length });

  return (
    <DialogShell
      eyebrow={eyebrow}
      title={title}
      subtitle={subtitle}
      size="lg"
      onClose={onClose}
    >
      {/* A full-width dialog leaves only 8px outside. The tab hangs 4px
          and reaches 4px inward, so reserve its width on the right. */}
      <div className="flex flex-wrap content-start justify-center gap-3 px-4 py-4 lg:px-6 lg:py-5 [@media(min-width:640px)]:max-lg:pointer-coarse:pl-3 [@media(min-width:640px)]:pointer-coarse:pr-9">
        {attachmentIds.map((id) => (
          <DialogAttachmentCard
            key={id}
            objectId={id}
            widthPx={ATTACHMENT_W_PX}
            onDismiss={onClose}
          />
        ))}
      </div>
    </DialogShell>
  );
}

function useHostName(host: AttachmentHost): string {
  const { t } = useTranslation("game");
  const ownSeat = useOwnSeat();
  const objectName = useGameStore((s) =>
    host.type === "object" ? s.gameState?.objects[host.objectId]?.name ?? null : null,
  );
  if (host.type === "object") return objectName ?? t("attachments.unknownHost");
  return getPlayerDisplayName(host.playerId, ownSeat, ownSeat === undefined ? "seat" : "opponent");
}
