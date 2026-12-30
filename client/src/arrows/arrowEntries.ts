import { create } from "zustand";

import type { ObjectId } from "../adapter/types.ts";
import type { BlockerAssignments } from "../stores/uiStore.ts";

/** The line a block drag draws from a card to a viewport point. */
export interface ArrowEntry {
  readonly source: ObjectId;
  readonly to: { readonly x: number; readonly y: number };
  readonly state: "free" | "legal";
}

export interface ArrowDraft {
  readonly aim: ArrowEntry | null;
  /** Where the staged arrow takes over. Written together with `aim: null`, after the edit. */
  readonly continues: {
    readonly key: string;
    readonly lift: ArrowEntry["to"];
    readonly assignments: BlockerAssignments;
  } | null;
}

/** Moving `aim` is picked up by the arrow stage without rendering. */
export const useArrowDraftStore = create<ArrowDraft>(() => ({ aim: null, continues: null }));
