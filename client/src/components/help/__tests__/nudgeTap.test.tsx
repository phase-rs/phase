import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { FlowHelpNudge } from "../FlowHelpNudge.tsx";
import { ReportCardNudge } from "../ReportCardNudge.tsx";
import { SandboxToolsNudge } from "../SandboxToolsNudge.tsx";

afterEach(cleanup);

describe("a first-run hint standing over a card", () => {
  it.each([
    ["flow", FlowHelpNudge, "setDismissedFlowHelpNudge"],
    ["sandbox", SandboxToolsNudge, "setDismissedSandboxToolsNudge"],
    ["report", ReportCardNudge, "setDismissedReportCardNudge"],
  ] as const)("%s closes on a tap anywhere on it, only while it covers", (id, Nudge, setter) => {
    const dismiss = vi.fn();
    usePreferencesStore.setState({ [setter]: dismiss });
    const { container } = render(<Nudge />);
    const nudge = container.querySelector(`[data-rail-nudge="${id}"]`)!;
    fireEvent.click(nudge);
    expect(dismiss).not.toHaveBeenCalled();
    nudge.setAttribute("data-rail-covering", "");
    fireEvent.click(nudge);
    expect(dismiss).toHaveBeenCalledWith(true);
  });
});
