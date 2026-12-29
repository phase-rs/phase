import { lazy, Suspense } from "react";

import { useActiveUiStyle } from "./applyUiStyle";
import { StyleBoundary } from "./StyleBoundary";
import { isArcadeStyle } from "./uiStyle";

const UiStyleLayer = lazy(() => import("./UiStyleLayer"));

/** The chosen interface style's own layer. The default look has none and loads none. */
export function UiStyleOverlay() {
  const uiStyle = useActiveUiStyle((s) => s.style);
  if (!isArcadeStyle(uiStyle)) return null;
  return (
    <StyleBoundary fallback={null}>
      <Suspense fallback={null}>
        <UiStyleLayer style={uiStyle} />
      </Suspense>
    </StyleBoundary>
  );
}
