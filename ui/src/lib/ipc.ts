import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";

export type AssistantState = "idle" | "listening" | "thinking" | "speaking" | "muted";
export type BargeMode = "classic" | "live";
export type IslandMode = "always" | "active" | "hidden";
export type SpeechMode = "local" | "api";
export type LlmProvider =
  | "opencode"
  | "openai"
  | "openrouter"
  | "groq"
  | "deepseek"
  | "gemini"
  | "anthropic"
  | "ollama"
  | "custom";

export interface LlmSettings {
  provider: LlmProvider;
  base_url: string;
  model: string;
}

export interface SttSettings {
  mode: SpeechMode;
  local_model: "gigaam" | "parakeet" | "qwen";
  api_provider: "openai" | "groq" | "custom";
  api_base_url: string;
  api_model: string;
  language: string;
}

export interface TtsSettings {
  mode: SpeechMode;
  local_engine: "supertonic" | "silero" | "piper";
  local_voice: string;
  api_provider: "openai" | "elevenlabs" | "custom";
  api_base_url: string;
  api_model: string;
  api_voice: string;
  volume: number;
  speed: number;
}

export interface InputSettings {
  input_device: string | null;
  vad_threshold: number;
  echo_cancellation: boolean;
  noise_suppression: boolean;
  activation_mode: "wake" | "push_to_talk";
  wake_words: string;
  push_to_talk_key: string;
}

export interface ServicesSettings {
  vision: boolean;
  memory: boolean;
  web_search: boolean;
  clipboard: boolean;
  media: boolean;
  shell: boolean;
  shell_mode: "confirm" | "safe";
  search_mode: "auto" | "wigolo" | "duckduckgo" | "tavily";
}

export interface PersonalitySettings {
  preset: "default" | "concise" | "jarvis" | "friendly" | "custom";
  custom_prompt: string;
  voice_concise: boolean;
}

export interface SystemSettings {
  start_with_windows: boolean;
  start_minimized: boolean;
  close_to_tray: boolean;
  hotkey: string;
  log_stt: boolean;
  log_tts: boolean;
}

export interface ScenarioAction {
  kind: string;
  value: string;
}

export interface Scenario {
  id: string;
  name: string;
  trigger: string;
  enabled: boolean;
  actions: ScenarioAction[];
}

export interface JarvisSettings {
  language: "en-US" | "ru-RU";
  llm: LlmSettings;
  stt: SttSettings;
  tts: TtsSettings;
  input: InputSettings;
  services: ServicesSettings;
  personality: PersonalitySettings;
  system: SystemSettings;
  scenarios: Scenario[];
  barge_mode: BargeMode;
  preferred_output_device: string | null;
  island_mode: IslandMode;
  sidebar_collapsed: boolean;
}

export interface ChatAttachmentInput {
  name: string;
  kind: "text" | "image";
  data: string;
}

export interface ChatSessionSummary {
  id: string;
  title: string;
  created_at: number;
  updated_at: number;
  message_count: number;
  preview: string;
}

export interface ConfirmRequest {
  id: string;
  title: string;
  detail: string;
}

export interface AudioOutput {
  id: string;
  name: string;
  adapter: string;
  is_default: boolean;
}

export interface LlmToolTiming {
  name: string;
  duration_ms: number;
}

export interface LlmRoundTiming {
  round: number;
  wait_ms: number;
  generation_ms: number;
  total_ms: number;
  first_sentence_ms?: number | null;
  tools?: LlmToolTiming[];
}

export interface LlmTiming {
  total_ms: number;
  tools_ms: number;
  rounds?: LlmRoundTiming[];
}

export interface TranscriptEntry {
  role: string;
  text: string;
  at: number;
  sources?: SourceLink[];
  attachments?: string[];
  trace?: string[];
  reasoning?: string;
  llm_timing?: LlmTiming;
}

export interface SourceLink {
  title: string;
  url: string;
  snippet?: string;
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
  settings: JarvisSettings;
  tts_volume?: number;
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
  command?: string;
  args?: string[];
}

export interface McpServiceInput {
  name: string;
  command: string;
  args: string[];
  env: Record<string, string>;
}

export interface McpInstallSpec {
  command: string;
  args: string[];
  env: Record<string, string>;
}

export interface McpCatalogEntry {
  id: string;
  suggestedName: string;
  name: string;
  description: string;
  repo: string;
  url: string;
  category: string;
  stars: number;
  source: string;
  catalogUrl: string;
  install?: McpInstallSpec;
  installNote?: string;
}

export interface ApiKeyStatus {
  id: string;
  label: string;
  configured: boolean;
  source: "app" | "env" | "none";
  description: string;
}

export interface SpotifyCliStatus {
  script_path: string;
  script_source: "bundled" | "override" | "legacy" | "missing";
  client_id_configured: boolean;
  client_id_source: "env" | "config" | "none";
  authorized: boolean;
  has_refresh_token: boolean;
  scopes: string[];
  missing_scopes: string[];
  needs_login: boolean;
}

export interface ModelStatus {
  id: string;
  group: "stt" | "tts";
  label: string;
  detail: string;
  installed: boolean;
  size_bytes: number;
  total_bytes: number;
  path: string;
}

export interface ProviderModelList {
  provider: string;
  label: string;
  configured: boolean;
  key_source: string;
  base_url: string;
  models: string[];
  error?: string | null;
}

export interface DownloadProgress {
  id: string;
  downloaded: number;
  total: number;
  percent: number;
  done: boolean;
  error?: string;
}

export const fallbackSettings: JarvisSettings = {
  language: "en-US",
  llm: {
    provider: "opencode",
    base_url: "https://opencode.ai/inference/go",
    model: "deepseek-v4.1-flash",
  },
  stt: {
    mode: "local",
    local_model: "gigaam",
    api_provider: "openai",
    api_base_url: "https://api.openai.com/v1",
    api_model: "gpt-4o-mini-transcribe",
    language: "ru",
  },
  tts: {
    mode: "local",
    local_engine: "supertonic",
    local_voice: "M3",
    api_provider: "openai",
    api_base_url: "https://api.openai.com/v1",
    api_model: "gpt-4o-mini-tts",
    api_voice: "alloy",
    volume: 100,
    speed: 1,
  },
  input: {
    input_device: null,
    vad_threshold: 0.01,
    echo_cancellation: true,
    noise_suppression: true,
    activation_mode: "wake",
    wake_words: "джарвис,jarvis",
    push_to_talk_key: "F8",
  },
  services: {
    vision: true,
    memory: true,
    web_search: true,
    clipboard: true,
    media: true,
    shell: true,
    shell_mode: "safe",
    search_mode: "auto",
  },
  personality: {
    preset: "default",
    custom_prompt: "",
    voice_concise: false,
  },
  system: {
    start_with_windows: false,
    start_minimized: false,
    close_to_tray: true,
    hotkey: "Ctrl+Shift+Space",
    log_stt: false,
    log_tts: false,
  },
  scenarios: [],
  barge_mode: "classic",
  preferred_output_device: null,
  island_mode: "always",
  sidebar_collapsed: false,
};

export const fallbackState: InitialState = {
  state: "idle",
  muted: false,
  barge_mode: "classic",
  hotkey: "Ctrl+Shift+Space",
  settings: fallbackSettings,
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
    return await listen<unknown>("jarvis://event", (event) => {
      const payload = event.payload;
      if (
        !payload ||
        typeof payload !== "object" ||
        typeof (payload as { type?: unknown }).type !== "string"
      ) {
        return;
      }
      handler(payload as EngineEvent);
    });
  } catch (error) {
    console.warn("JARVIS event stream unavailable", error);
    return () => {};
  }
}

export async function listenSettingsChanged(
  handler: (settings: JarvisSettings) => void,
): Promise<UnlistenFn> {
  try {
    return await listen<unknown>("jarvis://settings-changed", (event) => {
      const payload = event.payload;
      if (!payload || typeof payload !== "object") return;
      const settings = payload as Partial<JarvisSettings>;
      if (!settings.llm || !settings.stt || !settings.tts) return;
      handler(payload as JarvisSettings);
    });
  } catch {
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

export async function sendAsk(
  text: string,
  attachments: ChatAttachmentInput[] = [],
): Promise<void> {
  await invoke("send_ask", { text, attachments });
}

export async function listAudioInputs(): Promise<string[]> {
  return invoke<string[]>("list_audio_inputs");
}

export async function clearMemories(): Promise<number> {
  return invoke<number>("clear_memories");
}

export async function listChatSessions(): Promise<ChatSessionSummary[]> {
  return invoke<ChatSessionSummary[]>("list_chat_sessions");
}

export async function loadChatSession(id: string): Promise<TranscriptEntry[]> {
  return invoke<TranscriptEntry[]>("load_chat_session", { id });
}

export async function newChat(): Promise<void> {
  await invoke("new_chat");
}

export async function deleteChatSession(id: string): Promise<ChatSessionSummary[]> {
  return invoke<ChatSessionSummary[]>("delete_chat_session", { id });
}

export async function exportChat(id?: string): Promise<string> {
  return invoke<string>("export_chat", { id: id ?? null });
}

export async function listRemindersSafe(): Promise<ReminderItem[]> {
  try {
    return await listReminders();
  } catch {
    return [];
  }
}

export async function listenTranscript(
  handler: (transcript: TranscriptEntry[]) => void,
): Promise<UnlistenFn> {
  try {
    return await listen<TranscriptEntry[]>("jarvis://transcript", (event) =>
      handler(event.payload),
    );
  } catch {
    return () => {};
  }
}

export async function listenConfirmRequest(
  handler: (request: ConfirmRequest) => void,
): Promise<UnlistenFn> {
  try {
    return await listen<ConfirmRequest>("jarvis://confirm-request", (event) =>
      handler(event.payload),
    );
  } catch {
    return () => {};
  }
}

export async function resolveConfirmation(id: string, approved: boolean): Promise<void> {
  await invoke("resolve_confirmation", { id, approved });
}

export async function getAutostart(): Promise<boolean> {
  return invoke<boolean>("get_autostart");
}

export async function setAutostart(enabled: boolean): Promise<JarvisSettings> {
  return invoke<JarvisSettings>("set_autostart", { enabled });
}

export async function setHotkey(hotkey: string): Promise<JarvisSettings> {
  return invoke<JarvisSettings>("set_hotkey", { hotkey });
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

export async function addMcpService(input: McpServiceInput): Promise<void> {
  await invoke("add_mcp_service", { input });
}

export async function removeMcpService(name: string): Promise<void> {
  await invoke("remove_mcp_service", { name });
}

export async function searchMcpCatalog(query: string): Promise<McpCatalogEntry[]> {
  return invoke<McpCatalogEntry[]>("search_mcp_catalog", { query });
}

export async function listApiKeys(): Promise<ApiKeyStatus[]> {
  return invoke<ApiKeyStatus[]>("list_api_keys");
}

export async function setApiKey(id: string, value: string): Promise<void> {
  await invoke("set_api_key", { id, value });
}

export async function getSpotifyCliStatus(): Promise<SpotifyCliStatus> {
  return invoke<SpotifyCliStatus>("get_spotify_cli_status");
}

export async function setSpotifyClientId(clientId: string): Promise<SpotifyCliStatus> {
  return invoke<SpotifyCliStatus>("set_spotify_client_id", { clientId });
}

export async function loginSpotifyCli(): Promise<SpotifyCliStatus> {
  return invoke<SpotifyCliStatus>("login_spotify_cli");
}

export async function getSettings(): Promise<JarvisSettings> {
  return invoke<JarvisSettings>("get_settings");
}

export async function saveSettings(settings: JarvisSettings): Promise<JarvisSettings> {
  return invoke<JarvisSettings>("save_settings", { settings });
}

export async function listModels(): Promise<ModelStatus[]> {
  return invoke<ModelStatus[]>("list_models");
}

export async function listProviderModels(
  provider?: string,
  baseUrl?: string,
): Promise<ProviderModelList[]> {
  return invoke<ProviderModelList[]>("list_provider_models", {
    provider: provider ?? null,
    baseUrl: baseUrl ?? null,
  });
}

export async function downloadModel(id: string): Promise<void> {
  await invoke("download_model", { id });
}

export function listenDownloadProgress(
  handler: (progress: DownloadProgress) => void,
): Promise<UnlistenFn> {
  return listen<DownloadProgress>("jarvis://download-progress", (event) =>
    handler(event.payload),
  );
}

export async function testLlm(
  provider: LlmProvider,
  baseUrl: string,
  model: string,
): Promise<string> {
  return invoke<string>("test_llm", { provider, baseUrl, model });
}

export async function showMainWindow(): Promise<void> {
  await invoke("show_main_window");
}

export async function windowMinimize(): Promise<void> {
  await invoke("window_minimize");
}

export async function windowToggleMaximize(): Promise<boolean> {
  return invoke<boolean>("window_toggle_maximize");
}

export async function isWindowMaximized(): Promise<boolean> {
  try {
    return await invoke<boolean>("is_main_maximized");
  } catch {
    try {
      return await getCurrentWindow().isMaximized();
    } catch {
      return false;
    }
  }
}

export function listenWindowResized(handler: () => void): Promise<UnlistenFn> {
  return getCurrentWindow().onResized(() => handler());
}

export async function windowHide(): Promise<void> {
  await invoke("window_hide");
}
