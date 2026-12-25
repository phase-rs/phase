import { useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";

import type { DraftPickLogEntry } from "../../adapter/draft-adapter";
import { copyText } from "../../services/copyText";
import { formatDraftPickLog } from "../../services/draftPickLogExport";
import { downloadBlob } from "../../services/fileDownload";
import { menuButtonClass } from "../menu/buttonStyles";
import { ModalPanelShell } from "../ui/ModalPanelShell";
import { DraftCardTile } from "./DraftCardTile";

interface PickLogControlProps {
  loadPickLog: () => Promise<DraftPickLogEntry[]>;
  triggerClassName: string;
}

/** The button that opens the review of every booster this draft offered, and what was taken. */
export function PickLogControl({ loadPickLog, triggerClassName }: PickLogControlProps) {
  const { t } = useTranslation("draft");
  const triggerRef = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        onClick={() => setOpen(true)}
        aria-haspopup="dialog"
        className={triggerClassName}
      >
        {t("pickLog.open")}
      </button>
      <ModalPanelShell
        open={open}
        title={t("pickLog.title")}
        onClose={() => setOpen(false)}
        maxWidthClassName="max-w-5xl"
        bodyClassName="overflow-y-auto p-4 lg:p-6"
        returnFocusRef={triggerRef}
      >
        {open && <PickLogReview loadPickLog={loadPickLog} />}
      </ModalPanelShell>
    </>
  );
}

function PickLogReview({ loadPickLog }: Pick<PickLogControlProps, "loadPickLog">) {
  const { t } = useTranslation("draft");
  const selectId = useId();
  // One read per opening: the draft is over, so its log no longer changes.
  const load = useRef(loadPickLog);
  const [log, setLog] = useState<readonly DraftPickLogEntry[] | "pending" | "unavailable">("pending");
  const [index, setIndex] = useState(0);
  const [copied, setCopied] = useState(false);

  useEffect(() => {
    let current = true;
    load.current().then(
      (entries) => { if (current) setLog(entries); },
      () => { if (current) setLog("unavailable"); },
    );
    return () => { current = false; };
  }, []);

  if (log === "pending") return <p role="status" className="text-sm text-fg-muted">{t("pickLog.pending")}</p>;
  if (log === "unavailable") {
    return <p role="alert" className="text-sm text-amber-300/80">{t("pickLog.unavailable")}</p>;
  }
  const entry = log[index];
  if (entry === undefined) return <p role="status" className="text-sm text-fg-muted">{t("pickLog.empty")}</p>;

  const label = ({ pack_number, pick_number }: DraftPickLogEntry) => (
    t("pickLog.pick", { pack: pack_number + 1, pick: pick_number + 1 })
  );
  const button = (text: string, enabled: boolean, onClick: () => void) => (
    <button
      type="button"
      onClick={onClick}
      disabled={!enabled}
      className={menuButtonClass({ tone: "neutral", size: "sm", disabled: !enabled, className: "min-h-11" })}
    >
      {text}
    </button>
  );
  const handleCopy = async () => setCopied(await copyText(formatDraftPickLog(log)));
  const handleSave = () => {
    // A cancelled save dialog rejects; there is nothing to report.
    downloadBlob("draft-log.txt", new Blob([formatDraftPickLog(log)], { type: "text/plain" }))
      .catch(() => undefined);
  };
  const picked = new Set(entry.picked_card_instance_ids);

  return (
    <div className="flex flex-col gap-4">
      <div className="flex flex-wrap items-center gap-2">
        {button(t("pickLog.previous"), index > 0, () => setIndex(index - 1))}
        <label htmlFor={selectId} className="sr-only">{t("pickLog.choose")}</label>
        <select
          id={selectId}
          value={index}
          onChange={(event) => setIndex(Number(event.target.value))}
          className="min-h-11 rounded-md border border-hairline bg-slate-950/72 px-2 text-sm text-fg"
        >
          {log.map((option, position) => <option key={position} value={position}>{label(option)}</option>)}
        </select>
        {button(t("pickLog.next"), index < log.length - 1, () => setIndex(index + 1))}
        <span className="flex-1" />
        {button(copied ? t("pickLog.copied") : t("pickLog.copy"), true, () => { void handleCopy(); })}
        {button(t("pickLog.save"), true, handleSave)}
      </div>
      <ul aria-label={label(entry)} className="grid grid-cols-3 gap-2 sm:grid-cols-4 lg:grid-cols-5">
        {entry.offered.map((card) => {
          const taken = picked.has(card.instance_id);
          return (
            <li
              key={card.instance_id}
              data-picked={taken || undefined}
              className={`relative overflow-hidden rounded-[4.75%] ${taken ? "ring-2 ring-jade" : "opacity-60 ring-1 ring-white/10"}`}
            >
              <DraftCardTile
                name={card.name}
                sourcePrinting={{ setCode: card.set_code, collectorNumber: card.collector_number }}
                printing={card.printing}
              />
              {taken && (
                <span className="absolute inset-x-0 bottom-0 bg-slate-950/85 py-1 text-center text-xs font-semibold text-jade-text">
                  {t("pickLog.picked")}
                </span>
              )}
            </li>
          );
        })}
      </ul>
    </div>
  );
}
