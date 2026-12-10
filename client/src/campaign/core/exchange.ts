import { EXPORT_FORMAT } from "../config/campaignConfig";
import { migrateSave } from "./migrations";
import { assertValidSave } from "./save";
import { CampaignImportError, type CampaignExportFile, type CampaignSave } from "./types";

/** Serializes a save into the portable file format. `exportedAt` is an ISO timestamp. */
export function serializeExport(save: CampaignSave, exportedAt: string): string {
  const file: CampaignExportFile = { format: EXPORT_FORMAT, exportedAt, save };
  return JSON.stringify(file, null, 2);
}

/** Suggested file name for an export, safe for every common filesystem. */
export function exportFileName(save: CampaignSave): string {
  const slug = save.name
    .normalize("NFD")
    .replace(/[̀-ͯ]/g, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return `phase-campaign-${slug || "save"}.json`;
}

/**
 * Parses an exported file: checks the envelope, migrates old schemas to the
 * current one, then validates. Throws `CampaignImportError` on any problem.
 */
export function parseImport(text: string): CampaignSave {
  let data: unknown;
  try {
    data = JSON.parse(text);
  } catch {
    throw new CampaignImportError("invalid-json", "The file is not valid JSON");
  }
  if (
    typeof data !== "object" ||
    data === null ||
    (data as Record<string, unknown>).format !== EXPORT_FORMAT
  ) {
    throw new CampaignImportError("not-a-campaign-file", "The file is not a campaign export");
  }
  const migrated = migrateSave((data as CampaignExportFile).save);
  assertValidSave(migrated);
  return migrated;
}
