import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type AssistantState = "idle" | "listening" | "thinking" | "speaking" | "muted";
export type BargeMode = "classic" | "live";

export interface AudioOutput {
  id: string;
  name: string;
  adapter: string;
  is_default: boolean;
}

export interface TranscriptEntry {
  role: string;
  text: string;
  at: number;
}

export interface AudioLevel {
  input: number;
  output: number;
}

export interface InitialState {
  state: AssistantState;
  muted: boolean;
  barge_mode: BargeMode;
  hotkey: string;
  transcript: TranscriptEntry[];
  audio_outputs: AudioOutput[];
  audio_level: AudioLevel;
}

export interface EngineEvent {
  type: string;
  data: unknown;
}

export const fallbackState: InitialState = {
  state: "idle",
  muted: false,
  barge_mode: "classic",
  hotkey: "Ctrl+Shift+Space",
  transcript: [],
  audio_outputs: [],
  audio_level: { input: 0, output: 0 },
};

export async function getInitialStateSafe(): Promise<InitialState> {
  try {
    return await invoke<InitialState>("get_initial_state");
  } catch (error) {
    console.warn("JARVIS IPC unavailable", error);
    return fallbackState;
  }
}

export async function listenEngine(
  handler: (event: EngineEvent) => void,
): Promise<UnlistenFn> {
  try {
    return await listen<EngineEvent>("jarvis://event", (event) => handler(event.payload));
  } catch (error) {
    console.warn("JARVIS event stream unavailable", error);
    return () => {};
  }
}

export async function sendAsk(text: string): Promise<void> {
  await invoke("send_ask", { text });
}

export async function interruptTurn(): Promise<void> {
  await invoke("interrupt_turn");
}

export async function setMuted(muted: boolean): Promise<void> {
  await invoke("set_muted", { muted });
}

export async function setBargeMode(mode: BargeMode): Promise<void> {
  await invoke("set_barge_mode", { mode });
}

export async function listAudioOutputs(): Promise<AudioOutput[]> {
  return invoke<AudioOutput[]>("list_audio_outputs");
}

export async function setAudioOutput(device: string): Promise<string> {
  return invoke<string>("set_audio_output", { device, target: "system" });
}

export async function showMainWindow(): Promise<void> {
  await invoke("show_main_window");
}

export async function windowMinimize(): Promise<void> {
  await invoke("window_minimize");
}

export async function windowToggleMaximize(): Promise<void> {
  await invoke("window_toggle_maximize");
}

export async function windowHide(): Promise<void> {
  await invoke("window_hide");
}
