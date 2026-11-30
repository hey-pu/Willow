import type { ModelMapping } from "./api";

export const MODEL_DISPLAY_NAMES_STORAGE_KEY = "willow-model-display-names";
export const MAX_MODEL_DISPLAY_NAME_LENGTH = 80;

export type ModelDisplayNames = Record<string, Record<string, string>>;
export type ModelSourceCountKey = "models.sourceCountSingular" | "models.sourceCountPlural";

export function modelSourceCountKey(count: number): ModelSourceCountKey {
  return count === 1 ? "models.sourceCountSingular" : "models.sourceCountPlural";
}

export function normalizeModelDisplayName(value: string): string | null {
  const normalized = value.trim();
  if (!normalized) return null;
  if (/[\u0000-\u001f\u007f\u2028\u2029]/.test(normalized)) {
    throw new Error("Model display names must fit on one line.");
  }
  if (normalized.length > MAX_MODEL_DISPLAY_NAME_LENGTH) {
    throw new Error("Model display names must be 80 characters or fewer.");
  }
  return normalized;
}

export function reportModelDisplayName(
  rawModelId: string | null,
  mappings: ModelMapping[],
): string {
  const firstName = mappings[0]?.displayName;
  if (firstName && mappings.every((mapping) => mapping.displayName === firstName)) {
    return firstName;
  }
  return rawModelId ?? "";
}
