import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { CommanderCastAffordance } from "../CommanderCastAffordance.tsx";

afterEach(cleanup);

describe("command-zone guide", () => {
  it("shows a blocked release without the release-to-cast label even above the line", () => {
    render(<CommanderCastAffordance active armed allowed={false} look="commander" cost={undefined} tax={0} calm />);
    expect(screen.getByTestId("commander-cast-hint")).toHaveTextContent("Can't cast right now");
    expect(screen.getByTestId("commander-cast-hint")).not.toHaveTextContent("Release to cast");
    expect(screen.getByTestId("commander-cast-column")).toBeInTheDocument();
  });

  it("retains the signature line and engine cost but skips moving motes in calm mode", () => {
    render(
      <CommanderCastAffordance
        active armed allowed look="signature" cost={{ type: "Cost", generic: 4, shards: [] }} tax={2} calm
      />,
    );
    const hint = screen.getByTestId("commander-cast-hint");
    expect(hint).toHaveTextContent("Release to cast");
    expect(hint).toHaveTextContent("with command tax");
    expect(screen.getByTestId("commander-cast-line")).toHaveStyle({ opacity: 1 });
    expect(screen.getByTestId("commander-cast-sigil")).toBeInTheDocument();
    expect(screen.queryByTestId("commander-cast-mote")).not.toBeInTheDocument();
  });
});
