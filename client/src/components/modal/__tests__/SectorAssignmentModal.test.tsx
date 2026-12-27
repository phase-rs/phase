import { fireEvent, render, screen } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";

import type { GameObject, ObjectId } from "../../../adapter/types.ts";
import { SectorAssignmentModalContent } from "../SectorAssignmentModal.tsx";

function mockObjects(names: Record<ObjectId, string>): Record<ObjectId, GameObject> {
  return Object.fromEntries(
    Object.entries(names).map(([id, name]) => [id, { id: Number(id), name } as GameObject]),
  );
}

describe("SectorAssignmentModalContent", () => {
  it("disables confirm until every creature is assigned and dispatches AssignSectors", () => {
    const dispatch = vi.fn();
    render(
      <SectorAssignmentModalContent
        waitingFor={{ type: "SectorAssignment", data: { player: 0, creatures: [10, 20] } }}
        objects={mockObjects({ 10: "Grizzly Bears", 20: "Hill Giant" })}
        dispatch={dispatch}
      />,
    );

    const confirm = screen.getByRole("button", { name: "Confirm" });
    expect(confirm).toBeDisabled();

    const bearsGroup = screen.getByRole("group", { name: "Grizzly Bears" });
    fireEvent.click(bearsGroup.querySelectorAll("button")[0]); // Alpha
    expect(confirm).toBeDisabled();

    const giantGroup = screen.getByRole("group", { name: "Hill Giant" });
    fireEvent.click(giantGroup.querySelectorAll("button")[2]); // Gamma
    expect(confirm).toBeEnabled();

    fireEvent.click(confirm);
    expect(dispatch).toHaveBeenCalledTimes(1);
    expect(dispatch).toHaveBeenCalledWith({
      type: "AssignSectors",
      data: {
        assignments: [
          { creature: 10, sector: "Alpha" },
          { creature: 20, sector: "Gamma" },
        ],
      },
    });
  });
});
