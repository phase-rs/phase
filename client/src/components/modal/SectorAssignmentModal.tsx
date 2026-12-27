import { useState } from "react";
import { useTranslation } from "react-i18next";

import type { GameAction, GameState, ObjectId, Sector, WaitingFor } from "../../adapter/types.ts";
import { ChoiceOverlay, ConfirmButton } from "./ChoiceOverlay.tsx";

const SECTORS: readonly Sector[] = ["Alpha", "Beta", "Gamma"];

type SectorAssignmentWaitingFor = Extract<WaitingFor, { type: "SectorAssignment" }>;

interface SectorAssignmentModalProps {
  waitingFor: SectorAssignmentWaitingFor;
  objects?: GameState["objects"];
  dispatch: (action: GameAction) => void | Promise<void>;
}

/**
 * CR 704.5u / CR 702.158b: Space Sculptor sector-assignment prompt.
 * Each offered unassigned creature must be assigned to Alpha, Beta, or Gamma
 * sector before confirming. Display-only: the engine re-validates V1-V7 on
 * `GameAction::AssignSectors`.
 */
export function SectorAssignmentModalContent({
  waitingFor,
  objects,
  dispatch,
}: SectorAssignmentModalProps) {
  const { t } = useTranslation("game");
  const { creatures } = waitingFor.data;
  const [selections, setSelections] = useState<Partial<Record<ObjectId, Sector>>>({});

  const allAssigned = creatures.every((id) => selections[id] !== undefined);

  const assignOne = (creature: ObjectId, sector: Sector) => {
    setSelections((prev) => ({ ...prev, [creature]: sector }));
  };

  const assignAll = (sector: Sector) => {
    const next: Partial<Record<ObjectId, Sector>> = {};
    for (const creature of creatures) next[creature] = sector;
    setSelections(next);
  };

  const handleConfirm = () => {
    if (!allAssigned) return;
    dispatch({
      type: "AssignSectors",
      data: {
        assignments: creatures.map((creature) => ({
          creature,
          sector: selections[creature] as Sector,
        })),
      },
    });
  };

  const sectorLabel = (sector: Sector): string => {
    switch (sector) {
      case "Alpha":
        return t("sectorAssignment.alpha");
      case "Beta":
        return t("sectorAssignment.beta");
      case "Gamma":
        return t("sectorAssignment.gamma");
    }
  };

  return (
    <ChoiceOverlay
      title={t("sectorAssignment.title")}
      subtitle={t("sectorAssignment.subtitle")}
      maxWidthClassName="max-w-2xl"
      footer={
        <ConfirmButton
          onClick={handleConfirm}
          disabled={!allAssigned}
          label={t("sectorAssignment.confirm")}
        />
      }
    >
      <div className="flex w-full flex-col gap-3">
        {creatures.length > 1 && (
          <div className="flex flex-wrap items-center justify-center gap-2 pb-1">
            <span className="text-xs text-slate-400">{t("sectorAssignment.assignAll")}</span>
            {SECTORS.map((sector) => (
              <button
                key={sector}
                type="button"
                onClick={() => assignAll(sector)}
                className="rounded border border-white/15 bg-white/5 px-2.5 py-1 text-xs font-medium text-slate-200 transition hover:border-sky-400/60 hover:bg-sky-500/20"
              >
                {sectorLabel(sector)}
              </button>
            ))}
          </div>
        )}

        <div className="flex flex-col gap-2">
          {creatures.map((creatureId) => {
            const name = objects?.[creatureId]?.name ?? t("sectorAssignment.creatureFallback");
            const selected = selections[creatureId];
            return (
              <div
                key={creatureId}
                className="flex flex-wrap items-center justify-between gap-2 rounded-lg border border-white/10 bg-slate-900/70 px-3 py-2"
              >
                <span className="truncate text-sm font-medium text-slate-100">{name}</span>
                <div className="flex items-center gap-1.5" role="group" aria-label={name}>
                  {SECTORS.map((sector) => {
                    const active = selected === sector;
                    return (
                      <button
                        key={sector}
                        type="button"
                        aria-pressed={active}
                        onClick={() => assignOne(creatureId, sector)}
                        className={`rounded px-2.5 py-1 text-xs font-semibold transition ${
                          active
                            ? "border border-sky-300 bg-sky-500/80 text-white shadow"
                            : "border border-white/15 bg-white/5 text-slate-300 hover:border-sky-400/50 hover:bg-white/10"
                        }`}
                      >
                        {sectorLabel(sector)}
                      </button>
                    );
                  })}
                </div>
              </div>
            );
          })}
        </div>
      </div>
    </ChoiceOverlay>
  );
}
