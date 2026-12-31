const MODEL_KEY = "gitlibre.ai.model";
export const DEFAULT_AI_MODEL = "composer-2.5";

export function loadAiModel(): string {
  try {
    const raw = localStorage.getItem(MODEL_KEY)?.trim();
    return raw || DEFAULT_AI_MODEL;
  } catch {
    return DEFAULT_AI_MODEL;
  }
}

export function persistAiModel(model: string): void {
  const next = model.trim() || DEFAULT_AI_MODEL;
  localStorage.setItem(MODEL_KEY, next);
}
