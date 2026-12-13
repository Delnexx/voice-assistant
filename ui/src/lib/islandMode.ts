import { emit } from "@tauri-apps/api/event";
import { setIslandVisible, type AssistantState, type IslandMode } from "./ipc";

const STORAGE_KEY = "jarvis.island.mode";
export const ISLAND_MODE_EVENT = "jarvis:island-mode";

export function readIslandMode(): IslandMode {
  try {
    const value = localStorage.getItem(STORAGE_KEY);
    if (value === "active" || value === "hidden" || value === "always") {
      return value;
    }
  } catch {
    // Private mode or a browser preview without localStorage.
  }
  return "always";
}

export function writeIslandMode(mode: IslandMode): void {
  try {
    localStorage.setItem(STORAGE_KEY, mode);
  } catch {
    // The in-memory UI still reflects the change.
  }
  window.dispatchEvent(new CustomEvent(ISLAND_MODE_EVENT, { detail: mode }));
  void emit("jarvis://island-mode", mode).catch(() => {
    // Browser preview has no Tauri event bridge.
  });
}

export function assistantIsActive(state: AssistantState): boolean {
  return state === "listening" || state === "thinking" || state === "speaking";
}

export async function applyIslandMode(
  mode: IslandMode,
  state: AssistantState,
): Promise<void> {
  const visible = mode === "always" || (mode === "active" && assistantIsActive(state));
  try {
    await setIslandVisible(visible);
  } catch {
    // Browser preview and shutdown races are harmless.
  }
}
