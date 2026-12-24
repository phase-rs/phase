import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import stickerSheets from "../../../../crates/engine/src/game/stickers_data.json";
import type { ParsedDeck } from "../../services/deckParser";
import { searchCards } from "../../services/engineRuntime";
import type { SupplementarySection } from "./useDeckBuilder";

const sections = ["attraction_deck", "contraption_deck", "sticker_sheets"] as const;
const sheetNames = stickerSheets.map((sheet) => sheet.name);
const selectClass = "min-w-0 rounded border border-white/15 bg-gray-900 px-2 py-1 text-sm";

interface EditorProps {
  deck: ParsedDeck;
  onAdd: (section: SupplementarySection, name: string) => void;
  onRemove: (section: SupplementarySection, index: number) => void;
}

function CataloguePicker({ section, onAdd }: Pick<EditorProps, "onAdd"> & { section: SupplementarySection }) {
  const { t } = useTranslation("deck-builder");
  const [names, setNames] = useState<string[]>(section === "sticker_sheets" ? sheetNames : []);
  const [failed, setFailed] = useState(false);
  const [selection, setSelection] = useState("");

  useEffect(() => {
    if (section === "sticker_sheets") return;
    const type = section === "attraction_deck" ? "Attraction" : "Contraption";
    let active = true;
    async function load() {
      let page = await searchCards({ type });
      if (active && page.cards.length < page.total) {
        page = await searchCards({ type, limit: page.total });
      }
      if (active) setNames(page.cards.map((card) => card.name));
    }
    void load().catch(() => {
      if (active) setFailed(true);
    });
    return () => { active = false; };
  }, [section]);

  return (
    <>
      <div className="flex min-w-0 max-w-full gap-2">
        <select
          className={selectClass}
          aria-label={t("supplementary.chooseEntry")}
          value={selection}
          onChange={(event) => setSelection(event.target.value)}
        >
          <option value="">{t("supplementary.chooseEntry")}</option>
          {names.map((name) => <option key={name} value={name}>{name}</option>)}
        </select>
        <button
          type="button"
          className="rounded bg-cyan-900 px-3 py-1 text-sm disabled:opacity-50"
          disabled={!selection}
          onClick={() => onAdd(section, selection)}
        >
          {t("supplementary.add")}
        </button>
      </div>
      {failed && <p role="status" className="text-sm text-amber-200">{t("search.searchFailed")}</p>}
    </>
  );
}

export function SupplementaryDeckEditor({ deck, onAdd, onRemove }: EditorProps) {
  const { t } = useTranslation("deck-builder");
  const [open, setOpen] = useState(false);
  const [section, setSection] = useState<SupplementarySection>("attraction_deck");
  const entries = deck[section] ?? [];

  return (
    <div className="thin-scrollbar max-h-[40%] shrink-0 overflow-y-auto border-b border-white/10 px-3 py-1 text-sm">
      <button type="button" aria-expanded={open} className="py-1 font-semibold" onClick={() => setOpen(!open)}>
        <span aria-hidden="true">{open ? "▾ " : "▸ "}</span>{t("supplementary.title")}
      </button>
      {open && (
        <div className="space-y-2 pb-2">
          <div className="flex flex-wrap items-start gap-2">
            <select
              className={selectClass}
              aria-label={t("supplementary.section")}
              value={section}
              onChange={(event) => setSection(event.target.value as SupplementarySection)}
            >
              {sections.map((field) => <option key={field} value={field}>{t(`supplementary.${field}`)}</option>)}
            </select>
            <CataloguePicker key={section} section={section} onAdd={onAdd} />
          </div>
          {entries.length > 0 ? (
            <ul aria-label={t(`supplementary.${section}`)} className="space-y-1">
              {entries.map((name, index) => (
                <li key={`${index}-${name}`} className="flex items-center justify-between gap-2">
                  <span>{name}</span>
                  <button
                    type="button"
                    className="px-2 py-1 text-gray-300 hover:text-white"
                    aria-label={t("card.removeOne", { name })}
                    onClick={() => onRemove(section, index)}
                  >
                    {t("commanderPanel.remove")}
                  </button>
                </li>
              ))}
            </ul>
          ) : <p className="text-gray-400">{t("moveList.empty")}</p>}
        </div>
      )}
    </div>
  );
}
