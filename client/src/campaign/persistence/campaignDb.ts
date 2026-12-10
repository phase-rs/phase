import { createStore, del, entries, get, set } from "idb-keyval";

import { migrateSave } from "../core/migrations";
import { assertValidSave } from "../core/save";
import type { CampaignSave } from "../core/types";

/**
 * IndexedDB mirror of the campaign saves, one record per campaign keyed by id.
 * Records are migrated and validated on read, so an old or damaged record can
 * never reach the UI as a half-formed save.
 */

let _store: ReturnType<typeof createStore> | undefined;
function getCampaignStore(): ReturnType<typeof createStore> {
  if (!_store) _store = createStore("phase-campaign", "saves");
  return _store;
}

/** Test seam: drops the cached handle so a fresh database is opened. */
export function resetCampaignDbHandle(): void {
  _store = undefined;
}

function toSave(raw: unknown): CampaignSave | null {
  try {
    const migrated = migrateSave(raw);
    assertValidSave(migrated);
    return migrated;
  } catch (cause) {
    console.warn("[campaignDb] skipping unreadable save:", cause);
    return null;
  }
}

export async function listCampaignSaves(): Promise<CampaignSave[]> {
  const rows = await entries(getCampaignStore());
  return rows
    .map(([, raw]) => toSave(raw))
    .filter((save): save is CampaignSave => save !== null)
    .sort((a, b) => b.updatedAt.localeCompare(a.updatedAt));
}

export async function loadCampaignSave(id: string): Promise<CampaignSave | null> {
  const raw = await get(id, getCampaignStore());
  return raw === undefined ? null : toSave(raw);
}

export async function writeCampaignSave(save: CampaignSave): Promise<void> {
  assertValidSave(save);
  await set(save.id, save, getCampaignStore());
}

export async function deleteCampaignSave(id: string): Promise<void> {
  await del(id, getCampaignStore());
}
