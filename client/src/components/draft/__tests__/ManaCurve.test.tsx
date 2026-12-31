import { describe, expect, it } from "vitest";
import { render, within } from "@testing-library/react";

import { ManaCurve } from "../ManaCurve";

const DISTRIBUTION = [
  { color: "Blue" as const, count: 1, percentage: 50, display_percentage: 50 },
  { color: "Red" as const, count: 1, percentage: 50, display_percentage: 50 },
];

// The engine's curve buckets (0, 1, 2, 3, 4, 5, 6+): a one-drop and a three-drop.
const CURVE = [0, 1, 0, 1, 0, 0, 0];

function meterSemantics(curve: HTMLElement) {
  return within(curve).getAllByRole("meter").map((meter) => ({
    label: meter.getAttribute("aria-label"),
    min: meter.getAttribute("aria-valuemin"),
    max: meter.getAttribute("aria-valuemax"),
    now: meter.getAttribute("aria-valuenow"),
  }));
}

describe("ManaCurve", () => {
  it("keeps all seven meter semantics in the compact presentation", () => {
    const { container } = render(
      <>
        <ManaCurve curve={CURVE} unavailableLabel="unavailable" colorDistribution={DISTRIBUTION} />
        <ManaCurve curve={CURVE} unavailableLabel="unavailable" colorDistribution={DISTRIBUTION} presentation="compact" />
      </>,
    );

    const defaultCurve = container.querySelector<HTMLElement>("[data-mana-curve-presentation='default']")!;
    const compactCurve = container.querySelector<HTMLElement>("[data-mana-curve-presentation='compact']")!;
    expect(meterSemantics(compactCurve)).toEqual(meterSemantics(defaultCurve));
    expect(within(compactCurve).getAllByRole("meter")).toHaveLength(7);
    expect(within(compactCurve).getByText("Mana Curve")).toBeInTheDocument();
  });

  it("uses explicit compact geometry while retaining the full curve labels", () => {
    const { container } = render(
      <>
        <ManaCurve curve={[0, 1, 0, 0, 0, 0, 0]} unavailableLabel="unavailable" colorDistribution={DISTRIBUTION} />
        <ManaCurve curve={[0, 1, 0, 0, 0, 0, 0]} unavailableLabel="unavailable" colorDistribution={DISTRIBUTION} presentation="compact" />
      </>,
    );

    const defaultCurve = container.querySelector<HTMLElement>("[data-mana-curve-geometry='default']")!;
    const compactCurve = container.querySelector<HTMLElement>("[data-mana-curve-geometry='compact']")!;
    expect(defaultCurve.querySelector<HTMLElement>("[data-mana-curve-plot]")).toHaveStyle({ height: "124px" });
    expect(compactCurve.querySelector<HTMLElement>("[data-mana-curve-plot]")).toHaveStyle({ height: "52px" });
    expect(compactCurve).toHaveClass("gap-0.5");
    expect(compactCurve.querySelector("[data-mana-curve-title]")).toHaveClass("leading-none");
    expect(defaultCurve.querySelectorAll("[data-mana-curve-count]")).toHaveLength(7);
    expect(defaultCurve.querySelectorAll("[data-mana-curve-bucket]")).toHaveLength(7);
    expect(compactCurve.querySelectorAll("[data-mana-curve-count]")).toHaveLength(7);
    expect(compactCurve.querySelectorAll("[data-mana-curve-bucket]")).toHaveLength(7);
    expect(Array.from(compactCurve.querySelectorAll("[data-mana-curve-bucket]"), (bucket) => bucket.textContent))
      .toEqual(["0", "1", "2", "3", "4", "5", "6+"]);
    expect(compactCurve.querySelector("[data-mana-curve-meter='1'] [data-mana-curve-count]"))
      .toHaveTextContent("1");
  });

  it("renders the supplied engine distribution independently of the mana curve", () => {
    const { container } = render(
      <ManaCurve
        curve={[0, 1, 0, 0, 0, 0, 0]}
        unavailableLabel="unavailable"
        colorDistribution={[
          { color: "Blue", count: 1, percentage: 33.25, display_percentage: 33 },
          { color: "Red", count: 2, percentage: 66.75, display_percentage: 67 },
        ]}
      />,
    );

    expect(container.querySelector("[data-mana-curve-meter='0']"))
      .toHaveAttribute("aria-valuenow", "0");
    expect(container.querySelector("[data-mana-curve-meter='1']"))
      .toHaveAttribute("aria-valuenow", "1");
    expect(container.querySelector("[data-color-distribution]")).toHaveTextContent("U 33%");
    expect(container.querySelector("[data-color-distribution]")).toHaveTextContent("R 67%");
  });

  it("keeps only the bars and their meter semantics in the tiny presentation", () => {
    const { container } = render(
      <ManaCurve curve={CURVE} unavailableLabel="unavailable" colorDistribution={DISTRIBUTION} presentation="tiny" />,
    );
    const curve = container.querySelector<HTMLElement>("[data-mana-curve]")!;
    expect(meterSemantics(curve)).toHaveLength(7);
    expect(meterSemantics(curve)[1]).toMatchObject({ now: "1" });
    expect(curve.querySelector("[data-mana-curve-title]")).toHaveClass("sr-only");
    expect(curve.querySelector("[data-mana-curve-count]")).toBeNull();
    expect(curve.querySelector("[data-mana-curve-bucket]")).toBeNull();
    expect(curve.querySelector<HTMLElement>("[data-mana-curve-plot]")!.style.height).toBe("20px");
    expect(curve.textContent).not.toContain("50%");
  });

  it("withholds the meters while the engine's curve is unavailable", () => {
    const { container } = render(
      <ManaCurve curve={null} unavailableLabel="Deck statistics are unavailable" colorDistribution={DISTRIBUTION} />,
    );
    expect(container.querySelectorAll("[role='meter']")).toHaveLength(0);
    expect(container.querySelector("[data-mana-curve-unavailable]"))
      .toHaveTextContent("Deck statistics are unavailable");
  });

  it("renders engine-supplied signed preview deltas without mutating committed meter values", () => {
    const { container } = render(
      <ManaCurve
        curve={[0, 1, 0, 1, 2, 0, 0]}
        previewDeltas={[0, 1, 1, 0, -1, 0, 0]}
        unavailableLabel="unavailable"
        colorDistribution={[]}
        presentation="compact"
      />,
    );

    const oneDrop = container.querySelector<HTMLElement>("[data-mana-curve-meter='1']")!;
    expect(oneDrop).toHaveAttribute("aria-valuenow", "1");
    expect(oneDrop).toHaveAttribute("aria-valuetext", "1 (+1 preview)");
    expect(oneDrop).toHaveAttribute("data-mana-curve-preview-delta", "1");
    expect(oneDrop.querySelector("[data-mana-curve-count]")).toHaveTextContent("1+1");
    expect(oneDrop.querySelector("[data-mana-curve-preview-bar]")).toHaveAttribute("data-mana-curve-preview-direction", "increase");
    expect(oneDrop.querySelector("[data-mana-curve-bar]")).not.toBeNull();

    const twoDrop = container.querySelector<HTMLElement>("[data-mana-curve-meter='2']")!;
    expect(twoDrop).toHaveAttribute("aria-valuenow", "0");
    expect(twoDrop).toHaveAttribute("aria-valuetext", "0 (+1 preview)");
    expect(twoDrop.querySelector("[data-mana-curve-count]")).toHaveTextContent("+1");
    expect(twoDrop.querySelector("[data-mana-curve-preview-bar]")).not.toBeNull();

    const threeDrop = container.querySelector<HTMLElement>("[data-mana-curve-meter='3']")!;
    expect(threeDrop).toHaveAttribute("aria-valuenow", "1");
    expect(threeDrop).not.toHaveAttribute("aria-valuetext");
    expect(threeDrop.querySelector("[data-mana-curve-count]")).toHaveTextContent("1");
    expect(threeDrop.querySelector("[data-mana-curve-preview-bar]")).toBeNull();

    const fourDrop = container.querySelector<HTMLElement>("[data-mana-curve-meter='4']")!;
    expect(fourDrop).toHaveAttribute("aria-valuenow", "2");
    expect(fourDrop).toHaveAttribute("aria-valuetext", "2 (-1 preview)");
    expect(fourDrop).toHaveAttribute("data-mana-curve-preview-delta", "-1");
    expect(fourDrop.querySelector("[data-mana-curve-count]")).toHaveTextContent("2-1");
    expect(fourDrop.querySelector("[data-mana-curve-preview-bar]")).toHaveAttribute("data-mana-curve-preview-direction", "decrease");
    expect(fourDrop.querySelector("[data-mana-curve-bar]")).not.toBeNull();
  });

  it("renders positive and negative preview bar segments in the tiny presentation", () => {
    const { container } = render(
      <ManaCurve
        curve={[0, 1, 0, 0, 1, 0, 0]}
        previewDeltas={[0, 0, 0, 1, -1, 0, 0]}
        unavailableLabel="unavailable"
        colorDistribution={[]}
        presentation="tiny"
      />,
    );

    expect(container.querySelector("[data-mana-curve-meter='3'] [data-mana-curve-preview-bar]")).toHaveAttribute(
      "data-mana-curve-preview-direction",
      "increase",
    );
    expect(container.querySelector("[data-mana-curve-meter='3']")).toHaveAttribute("aria-valuetext", "0 (+1 preview)");
    expect(container.querySelector("[data-mana-curve-meter='4'] [data-mana-curve-preview-bar]")).toHaveAttribute(
      "data-mana-curve-preview-direction",
      "decrease",
    );
    expect(container.querySelector("[data-mana-curve-meter='4']")).toHaveAttribute("aria-valuetext", "1 (-1 preview)");
    expect(container.querySelector("[data-mana-curve-count]")).toBeNull();
  });
});
