// ─── Keep clear ───
// Boxes an effect may not paint in: the name plates near a card that breaks
// beside its pile. The test is on the drawn pixel, because a shard burst toward
// the viewer lands on the screen away from its place on the board. Only an
// effect that is given boxes compiles the test in.

import { type BufferGeometry, type Mesh, type Points, type ShaderMaterial, Vector4 } from "three";

import type { PresentingBounds } from "../../../utils/visibleRect.ts";

export interface KeepClear {
  /** Viewport boxes, read each frame. */
  boxes(): readonly PresentingBounds[];
  /** The canvas drawn on: its buffer's size follows the pixel ratio. */
  canvas: Pick<HTMLCanvasElement, "width">;
}

/** Boxes one effect can keep clear of. */
const KEEP_CLEAR_MAX = 8;

const KEEP_CLEAR_GLSL = /* glsl */ `
  uniform vec4 uKeepClear[${KEEP_CLEAR_MAX}];
  bool keptClear() {
    for (int i = 0; i < ${KEEP_CLEAR_MAX}; i++) {
      vec4 box = uKeepClear[i];
      if (gl_FragCoord.x > box.x && gl_FragCoord.x < box.z && gl_FragCoord.y > box.y && gl_FragCoord.y < box.w) return true;
    }
    return false;
  }`;
const MAIN = "void main() {";

/** Adds the test to every pass of an effect. The returned function writes the
 *  boxes for one frame, as drawing-buffer pixels whose y runs up from the
 *  canvas's bottom edge. */
export function keepPassesClear(materials: readonly ShaderMaterial[]): (keepClear: KeepClear, origin: DOMRectReadOnly) => void {
  const slots = Array.from({ length: KEEP_CLEAR_MAX }, () => new Vector4());
  const uniform = { value: slots };
  for (const material of materials) {
    material.fragmentShader = material.fragmentShader.replace(MAIN, `${KEEP_CLEAR_GLSL}\n  ${MAIN}\n    if (keptClear()) discard;`);
    material.uniforms.uKeepClear = uniform;
  }
  return ({ boxes, canvas }, origin) => {
    const shown = boxes();
    const pixelRatio = origin.width > 0 ? canvas.width / origin.width : 1;
    slots.forEach((slot, i) => {
      const box = shown[i];
      if (!box) slot.set(0, 0, 0, 0);
      else {
        slot.set(
          (box.left - origin.left) * pixelRatio,
          (origin.bottom - box.bottom) * pixelRatio,
          (box.right - origin.left) * pixelRatio,
          (origin.bottom - box.top) * pixelRatio,
        );
      }
    });
  };
}

type Pass = Mesh<BufferGeometry, ShaderMaterial> | Points<BufferGeometry, ShaderMaterial>;

/** An effect's warm-up passes, turned into those that keep clear. */
export function keptClearPasses(passes: readonly Pass[]): readonly Pass[] {
  keepPassesClear(passes.map(({ material }) => material));
  for (const pass of passes) pass.name = pass.name.replace("-warmup", "-kept-clear-warmup");
  return passes;
}
