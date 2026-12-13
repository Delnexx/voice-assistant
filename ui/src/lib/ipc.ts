import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

export type AssistantState = "idle" | "listening" | "thinking" | "speaking" | "muted";
export type BargeMode = "classic" | "live";
export type IslandMode = "always" | "active" | "hidden";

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
  sources?: SourceLink[];
}

export interface SourceLink {
  title: string;
  url: string;
}

export interface ToolActivity {
  label: string;
  detail?: string;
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

export interface ReminderItem {
  id: number;
  label: string;
  at: string;
  display: string;
}

export interface MemoryItem {
  id: number;
  category: string;
  content: string;
}

export interface PcFolder {
  name: string;
  path: string;
}

export interface PcSummary {
  apps: string[];
  folders: PcFolder[];
  playlists: string[];
  macros: string[];
  notes: string[];
}

export interface ConnectedService {
  name: string;
  enabled: boolean;
}

export interface ApiKeyStatus {
  id: string;
  label: string;
  configured: boolean;
  source: "app" | "env" | "none";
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

export async function isMainWindowVisible(): Promise<boolean> {
  try {
    return await getCurrentWindow().isVisible();
  } catch {
    return true;
  }
}

export async function listenMainVisibility(
  handler: (visible: boolean) => void,
): Promise<UnlistenFn> {
  return listen<boolean>("jarvis://main-visibility", (event) => handler(event.payload));
}

export async function sendAsk(text: string): Promise<void> {
  await invoke("send_ask", { text });
}

export async function interruptTurn(): Promise<void> {
  await invoke("interrupt_turn");
}

export async function openSource(url: string): Promise<void> {
  await invoke("open_source", { url });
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

export async function getOutputVolume(device?: string): Promise<number> {
  return invoke<number>("get_output_volume", { device: device ?? null });
}

export async function setOutputVolume(
  value: number,
  device?: string,
  target = "system",
): Promise<string> {
  return invoke<string>("set_output_volume", {
    value: Math.max(0, Math.min(100, Math.round(value))),
    device: device ?? null,
    target,
  });
}

export async function getTtsVolume(): Promise<number> {
  return invoke<number>("get_tts_volume");
}

export async function setTtsVolume(value: number): Promise<void> {
  await invoke("set_tts_volume", {
    value: Math.max(0, Math.min(100, Math.round(value))),
  });
}

export async function setIslandVisible(visible: boolean): Promise<void> {
  await invoke("set_island_visible", { visible });
}

export async function isIslandVisible(): Promise<boolean> {
  return invoke<boolean>("is_island_visible");
}

export async function listReminders(): Promise<ReminderItem[]> {
  return invoke<ReminderItem[]>("list_reminders");
}

export async function deleteReminder(id: number): Promise<void> {
  await invoke("delete_reminder", { id });
}

export async function listMemories(): Promise<MemoryItem[]> {
  return invoke<MemoryItem[]>("list_memories");
}

export async function deleteMemory(id: number): Promise<void> {
  await invoke("delete_memory", { id });
}

export async function getPcSummary(): Promise<PcSummary> {
  return invoke<PcSummary>("get_pc_summary");
}

export async function rescanPcMap(): Promise<PcSummary> {
  return invoke<PcSummary>("rescan_pc_map");
}

export async function listConnectedServices(): Promise<ConnectedService[]> {
  return invoke<ConnectedService[]>("list_connected_services");
}

export async function setServiceEnabled(name: string, enabled: boolean): Promise<void> {
  await invoke("set_service_enabled", { name, enabled });
}

export async function listApiKeys(): Promise<ApiKeyStatus[]> {
  return invoke<ApiKeyStatus[]>("list_api_keys");
}

export async function setApiKey(id: string, value: string): Promise<void> {
  await invoke("set_api_key", { id, value });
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
