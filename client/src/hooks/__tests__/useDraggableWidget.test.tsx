import { render } from "@testing-library/react";
import type { MotionValue } from "framer-motion";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { useDraggableWidget, type DraggableTarget } from "../useDraggableWidget.ts";

const RAIL: DraggableTarget = { kind: "widget", key: "actionRail" };
const HOME = { left: 100, top: 600, width: 200, height: 80 };
const saved = usePreferencesStore.getState().flexLayout;

let y: MotionValue<number>;
function Rail() {
  const widget = useDraggableWidget(RAIL);
  y = widget.y;
  return <div ref={widget.ref} />;
}

/** The box is drawn `translation` pixels below its docked place, whatever the hook has set since. */
function drawnAt(translation: number) {
  vi.stubGlobal("DOMMatrixReadOnly", class { e = 0; f = translation; });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue(
    new DOMRect(HOME.left, HOME.top + translation, HOME.width, HOME.height),
  );
}

beforeEach(() => {
  vi.stubGlobal("innerWidth", 1000);
  vi.stubGlobal("innerHeight", 700);
  usePreferencesStore.setState({ flexLayout: { ...saved, widgets: { actionRail: { dx: 0, dy: -2000 } } } });
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  usePreferencesStore.setState({ flexLayout: saved });
});

it.each([
  ["already drawn there", -2000],
  ["not drawn there yet", 0],
])("brings a saved offset past the screen edge back into view when it is %s", (_, translation) => {
  drawnAt(translation);
  render(<Rail />);
  // The box's lower edge stands 24 pixels inside the screen.
  expect(HOME.top + HOME.height + y.get()).toBe(24);
});
