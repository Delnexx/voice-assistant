import { useCallback, useEffect, useRef, useState } from "react";
import {
  downloadModel,
  getOutputVolume,
  getTtsVolume,
  interruptTurn,
  isMainWindowVisible,
  isWindowMaximized,
  listAudioOutputs,
  listenConfirmRequest,
  listenDownloadProgress,
  listenEngine,
  listenMainVisibility,
  listenSettingsChanged,
  listenTranscript,
  listenWindowResized,
  resolveConfirmation,
  saveSettings,
  sendAsk,
  setAudioOutput,
  setMuted,
  setOutputVolume,
  setTtsVolume,
  windowHide,
  windowMinimize,
  windowToggleMaximize,
  type AssistantState,
  type AudioLevel,
  type AudioOutput,
  type BargeMode,
  type ChatAttachmentInput,
  type ConfirmRequest,
  type DownloadProgress,
  type InitialState,
  type IslandMode,
  type JarvisSettings,
  type LlmTiming,
  type SourceLink,
  type ToolActivity,
  type TranscriptEntry,
} from "../lib/ipc";
import { applyIslandMode, readIslandMode, writeIslandMode } from "../lib/islandMode";
import type { ViewId } from "../lib/views";
import DialogueView from "./DialogueView";
import { Icon } from "./Icon";
import SettingsView from "./SettingsView";
import Sidebar from "./Sidebar";
import TitleBar from "./TitleBar";

function humanizeError(raw: string): string {
  const lower = raw.toLowerCase();
  if (
    lower.includes("live barge") ||
    lower.includes("aec") ||
    lower.includes("loopback") ||
    lower.includes("wake listener")
  ) {
    return "Живой диалог включится, когда микрофон и звук будут готовы.";
  }
  if (lower.includes("engine is not running")) {
    return "JARVIS ещё запускается. Попробуйте через пару секунд.";
  }
  if (lower.includes("spotify")) {
    return "Не удалось выполнить действие со Spotify.";
  }
  if (
    lower.includes("изображен") ||
    lower.includes("vision") ||
    lower.includes("вложен") ||
    lower.includes("зрение")
  ) {
    return raw.length > 180 ? `${raw.slice(0, 180)}…` : raw;
  }
  if (
    lower.includes("http") ||
    lower.includes("timeout") ||
    lower.includes("таймаут") ||
    lower.includes("поиск") ||
    lower.includes("search") ||
    lower.includes("wigolo") ||
    lower.includes("github") ||
    lower.includes("ошибка инструмента") ||
    lower.includes("llm") ||
    lower.includes("turn ended")
  ) {
    const clean = raw.replace(/^Error:\s*/i, "").trim();
    return `Не удалось получить ответ: ${
      clean.length > 220 ? `${clean.slice(0, 220)}…` : clean
    }`;
  }
  return "Что-то пошло не так. Попробуйте ещё раз.";
}

function readSidebarState(settingsValue: boolean): boolean {
  return settingsValue;
}

function buildLlmTimingFromPerf(data: unknown): LlmTiming | undefined {
  if (!data || typeof data !== "object") return undefined;
  const perf = data as {
    llm_rounds?: Array<{
      round?: unknown;
      ttft_ms?: unknown;
      total_ms?: unknown;
      first_sentence_ms?: unknown;
    }>;
    tools?: Array<{
      name?: unknown;
      duration_ms?: unknown;
      round?: unknown;
    }>;
  };
  const rawRounds = Array.isArray(perf.llm_rounds) ? perf.llm_rounds : [];
  const rawTools = Array.isArray(perf.tools) ? perf.tools : [];
  const tools = rawTools
    .map((tool) => ({
      name: String(tool.name ?? ""),
      duration_ms: Math.max(0, Number(tool.duration_ms) || 0),
      round: Math.max(1, Number(tool.round) || 1),
    }))
    .filter((tool) => tool.name.length > 0);
  const rounds = rawRounds.map((item) => {
    const round = Math.max(1, Number(item.round) || 1);
    const wait_ms = Math.max(0, Number(item.ttft_ms) || 0);
    const total_ms = Math.max(0, Number(item.total_ms) || 0);
    const firstSentence =
      item.first_sentence_ms === null || item.first_sentence_ms === undefined
        ? undefined
        : Math.max(0, Number(item.first_sentence_ms) || 0);
    return {
      round,
      wait_ms,
      generation_ms: Math.max(0, total_ms - wait_ms),
      total_ms,
      first_sentence_ms: firstSentence,
      tools: tools
        .filter((tool) => tool.round === round)
        .map(({ name, duration_ms }) => ({ name, duration_ms })),
    };
  });
  if (rounds.length === 0 && tools.length === 0) return undefined;
  return {
    total_ms: rounds.reduce((sum, round) => sum + round.total_ms, 0),
    tools_ms: tools.reduce((sum, tool) => sum + tool.duration_ms, 0),
    rounds,
  };
}

function sourceCountLabel(count: number): string {
  const mod10 = count % 10;
  const mod100 = count % 100;
  if (mod10 === 1 && mod100 !== 11) return `${count} источник`;
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) {
    return `${count} источника`;
  }
  return `${count} источников`;
}

function traceForToolStarted(name?: string, detail?: string): string | null {
  const clean = (detail ?? "").trim();
  if (!name) return null;
  switch (name) {
    case "web_search":
      return clean ? `Ищу в интернете: «${clean}»` : "Поиск в интернете";
    case "fetch_page":
      return clean ? `Читаю страницу: ${clean}` : "Читаю страницу";
    case "get_weather":
      return clean ? `Уточняю погоду: ${clean}` : "Уточняю погоду";
    case "see_screen":
      return "Смотрю на экран";
    case "play_music":
    case "mcp__spotify__play":
    case "spotify_dj":
      return clean ? `Включаю: ${clean}` : "Включаю музыку";
    case "play_playlist":
    case "play_playlist_track":
    case "play_set":
      return clean ? `Включаю плейлист: ${clean}` : "Включаю плейлист";
    case "spotify_control":
    case "media_control":
    case "mcp__spotify__control":
      return clean ? `Управляю воспроизведением: ${clean}` : "Управляю воспроизведением";
    case "spotify_queue":
    case "mcp__spotify__queue":
      return "Управляю очередью Spotify";
    case "spotify_devices":
    case "mcp__spotify__devices":
      return "Проверяю устройства Spotify";
    case "mcp__spotify__search":
      return clean ? `Ищу в Spotify: ${clean}` : "Ищу в Spotify";
    case "mcp__spotify__status":
      return "Проверяю, что играет в Spotify";
    case "mcp__spotify__playlists":
    case "mcp__spotify__playlist":
      return "Смотрю плейлисты Spotify";
    case "mcp__spotify__whoami":
      return "Проверяю аккаунт Spotify";
    default: {
      const label = actionLabelForTool(name);
      return clean ? `${label}: ${clean}` : label;
    }
  }
}

function summarizeToolResult(summary: string): string {
  return summary.replace(/\s*\(\d+ms(?:[^)]*)\)\s*$/, "").trim();
}

function actionLabelForTool(name?: string): string {
  switch (name) {
    case "open_app":
      return "Открываю приложение";
    case "open_url":
      return "Открываю сайт";
    case "play_music":
    case "play_playlist":
    case "play_playlist_track":
    case "play_set":
    case "mcp__spotify__play":
    case "mcp__spotify__playlist":
      return "Включаю музыку";
    case "spotify_control":
    case "media_control":
    case "mcp__spotify__control":
      return "Управляю воспроизведением";
    case "spotify_queue":
    case "mcp__spotify__queue":
      return "Управляю очередью Spotify";
    case "mcp__spotify__status":
      return "Проверяю, что играет в Spotify";
    case "mcp__spotify__search":
      return "Ищу в Spotify";
    case "mcp__spotify__playlists":
      return "Смотрю плейлисты Spotify";
    case "audio_output":
      return "Настраиваю звук";
    case "window_control":
      return "Управляю окнами";
    case "clipboard":
      return "Работаю с буфером обмена";
    case "run_command":
      return "Выполняю команду";
    default:
      return "Выполняю действие";
  }
}

function traceForToolFinished(
  name?: string,
  summary?: string,
  sources?: SourceLink[],
): string | null {
  const lower = (summary ?? "").toLowerCase();
  switch (name) {
    case "web_search": {
      if ((sources?.length ?? 0) > 0) return `Найдено источников: ${sources!.length}`;
      if (lower.includes("не дал")) return "Поиск не дал результатов";
      if (lower.includes("ошибка")) return "Ошибка поиска";
      return null;
    }
    case "fetch_page":
      return lower.includes("ошибка") ? null : "Страница прочитана";
    case "see_screen":
      return lower.includes("ошибка") ? null : "Снимок экрана проанализирован";
    case "get_weather":
      return lower.includes("ошибка") ? null : "Погода получена";
    default: {
      const clean = summarizeToolResult(summary ?? "").split("\n")[0]?.trim() ?? "";
      if (!clean) return null;
      if (clean.toLowerCase().startsWith("ошибка")) {
        return clean.length > 150 ? `Ошибка: ${clean.slice(0, 150)}…` : `Ошибка: ${clean}`;
      }
      return clean.length > 170 ? `${clean.slice(0, 170)}…` : clean;
    }
  }
}

export default function MainWindow({ initial }: { initial: InitialState }) {
  const [state, setState] = useState<AssistantState>(initial.state);
  const [muted, setMutedState] = useState(initial.muted);
  const [transcript, setTranscript] = useState<TranscriptEntry[]>(initial.transcript);
  const [outputs, setOutputs] = useState<AudioOutput[]>(initial.audio_outputs);
  const [selectedOutput, setSelectedOutput] = useState(
    initial.settings.preferred_output_device ??
      initial.audio_outputs.find((output) => output.is_default)?.id ??
      initial.audio_outputs[0]?.id ??
      "",
  );
  const [outputVolume, setOutputVolumeState] = useState(0);
  const [ttsVolume, setTtsVolumeState] = useState(() => {
    const stored = initial.settings?.tts?.volume ?? initial.tts_volume;
    return Number.isFinite(stored)
      ? Math.max(0, Math.min(100, Math.round(Number(stored))))
      : 100;
  });
  const [downloading, setDownloading] = useState<string | null>(null);
  const [downloadProgress, setDownloadProgress] = useState<
    Record<string, DownloadProgress>
  >({});
  const [view, setView] = useState<ViewId>("dialogue");
  const [settings, setSettings] = useState<JarvisSettings>(initial.settings);
  const [collapsed, setCollapsed] = useState(() =>
    readSidebarState(initial.settings.sidebar_collapsed),
  );
  const [islandMode, setIslandModeState] = useState<IslandMode>(
    initial.settings.island_mode ?? readIslandMode(),
  );
  const islandModeRef = useRef(islandMode);
  islandModeRef.current = islandMode;
  const [input, setInput] = useState("");
  const [notice, setNotice] = useState("");
  const [streaming, setStreaming] = useState(false);
  const [activity, setActivity] = useState<ToolActivity | null>(null);
  const [liveSources, setLiveSources] = useState<SourceLink[]>([]);
  const [liveTrace, setLiveTrace] = useState<string[]>([]);
  const [liveReasoning, setLiveReasoning] = useState("");
  const [draftReply, setDraftReply] = useState("");
  const [confirmRequest, setConfirmRequest] = useState<ConfirmRequest | null>(null);
  const [windowVisible, setWindowVisible] = useState(true);
  const [maximized, setMaximized] = useState(false);
  const levelRef = useRef<AudioLevel>(initial.audio_level);
  const pendingSourcesRef = useRef<SourceLink[]>([]);
  const pendingTraceRef = useRef<string[]>([]);
  const pendingPhasesRef = useRef<string[]>([]);
  const pendingLlmTimingRef = useRef<LlmTiming | undefined>(undefined);
  const sawDeltasRef = useRef(false);
  const busyRef = useRef(false);
  const outputTimer = useRef<number | undefined>(undefined);
  const ttsTimer = useRef<number | undefined>(undefined);
  const ttsDraggingUntil = useRef(0);
  const selectedOutputRef = useRef(selectedOutput);
  selectedOutputRef.current = selectedOutput;
  const shellRef = useRef<HTMLDivElement>(null);

  const hotkey = initial.hotkey || "Ctrl+Shift+Space";

  useEffect(() => {
    const shell = shellRef.current;
    if (!shell) return;
    const target = { x: 0, y: 0 };
    const current = { x: 0, y: 0 };
    const onPointerMove = (event: PointerEvent) => {
      target.x = (event.clientX / Math.max(1, window.innerWidth) - 0.5) * 2;
      target.y = (event.clientY / Math.max(1, window.innerHeight) - 0.5) * 2;
    };
    const onPointerLeave = () => {
      target.x = 0;
      target.y = 0;
    };
    let frame = 0;
    const tick = () => {
      current.x += (target.x - current.x) * 0.075;
      current.y += (target.y - current.y) * 0.075;
      shell.style.setProperty("--parallax-x", current.x.toFixed(4));
      shell.style.setProperty("--parallax-y", current.y.toFixed(4));
      frame = requestAnimationFrame(tick);
    };
    window.addEventListener("pointermove", onPointerMove);
    document.addEventListener("pointerleave", onPointerLeave);
    frame = requestAnimationFrame(tick);
    return () => {
      cancelAnimationFrame(frame);
      window.removeEventListener("pointermove", onPointerMove);
      document.removeEventListener("pointerleave", onPointerLeave);
    };
  }, []);

  const showNotice = useCallback((message: string) => {
    setNotice(message);
  }, []);

  useEffect(() => {
    if (!notice) return;
    const timer = window.setTimeout(() => setNotice(""), 4600);
    return () => window.clearTimeout(timer);
  }, [notice]);

  const refreshVolumes = useCallback(async () => {
    try {
      const list = await listAudioOutputs();
      if (list.length > 0) {
        setOutputs(list);
        const preferred =
          list.find((output) => output.id === selectedOutputRef.current) ??
          list.find((output) => output.is_default) ??
          list[0];
        setSelectedOutput(preferred.id);
        setOutputVolumeState(await getOutputVolume(preferred.id));
      }
    } catch {
      // Keep the last known device/value.
    }
    try {
      setTtsVolumeState(await getTtsVolume());
    } catch {
      // Keep the last known value.
    }
  }, []);

  useEffect(() => {
    let active = true;
    const load = async () => {
      try {
        const list = await listAudioOutputs();
        if (!active || list.length === 0) return;
        setOutputs(list);
        const preferred =
          list.find((output) => output.id === selectedOutputRef.current) ??
          list.find((output) => output.is_default) ??
          list[0];
        if (preferred) {
          setSelectedOutput(preferred.id);
          setOutputVolumeState(await getOutputVolume(preferred.id));
        }
      } catch {
        // Browser preview or the audio service is not ready yet.
      }
      try {
        const volume = await getTtsVolume();
        if (active) setTtsVolumeState(volume);
      } catch {
        // Keep the default.
      }
    };
    void load();
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    if (view === "settings") void refreshVolumes();
  }, [refreshVolumes, view]);

  useEffect(() => {
    let cancelled = false;
    let unlisten = () => {};
    void listenDownloadProgress((event) => {
      if (cancelled) return;
      setDownloadProgress((current) => ({ ...current, [event.id]: event }));
      if (event.done) {
        setDownloading((current) => (current === event.id ? null : current));
        if (event.error) showNotice(event.error);
        else showNotice("Модель установлена.");
      }
    })
      .then((stop) => {
        if (cancelled) stop();
        else unlisten = stop;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      unlisten();
    };
  }, [showNotice]);

  useEffect(() => {
    let cancelled = false;
    let unlisten = () => {};
    void listenSettingsChanged((next) => {
      if (cancelled) return;
      setSettings(next);
      const volume = Number(next.tts?.volume);
      if (Number.isFinite(volume) && Date.now() > ttsDraggingUntil.current) {
        setTtsVolumeState(Math.max(0, Math.min(100, Math.round(volume))));
      }
      setIslandModeState(next.island_mode);
      setCollapsed(next.sidebar_collapsed);
      writeIslandMode(next.island_mode);
    })
      .then((stop) => {
        if (cancelled) stop();
        else unlisten = stop;
      })
      .catch(() => {});
    return () => {
      cancelled = true;
      unlisten();
    };
  }, []);

  useEffect(() => {
    let active = true;
    let unlistenVisibility = () => {};
    void isMainWindowVisible().then((visible) => {
      if (active) setWindowVisible(visible);
    });
    void listenMainVisibility((visible) => {
      if (active) setWindowVisible(visible);
    })
      .then((stop) => {
        if (active) unlistenVisibility = stop;
        else stop();
      })
      .catch(() => {});
    return () => {
      active = false;
      unlistenVisibility();
    };
  }, []);

  useEffect(() => {
    let active = true;
    let unlisten = () => {};
    const refresh = () => {
      void isWindowMaximized().then((value) => {
        if (active) setMaximized(value);
      });
    };
    refresh();
    void listenWindowResized(refresh)
      .then((stop) => {
        if (active) unlisten = stop;
        else stop();
      })
      .catch(() => {});
    return () => {
      active = false;
      unlisten();
    };
  }, []);

  useEffect(() => {
    let active = true;
    let unlistenTranscript = () => {};
    let unlistenConfirm = () => {};
    void listenTranscript((next) => {
      if (!active) return;
      pendingSourcesRef.current = [];
      pendingTraceRef.current = [];
      pendingPhasesRef.current = [];
      pendingLlmTimingRef.current = undefined;
      sawDeltasRef.current = false;
      busyRef.current = false;
      setTranscript(next);
      setStreaming(false);
      setActivity(null);
      setLiveSources([]);
      setLiveTrace([]);
      setLiveReasoning("");
      setDraftReply("");
    }).then((stop) => {
      if (active) unlistenTranscript = stop;
      else stop();
    });
    void listenConfirmRequest((request) => {
      if (active) setConfirmRequest(request);
    }).then((stop) => {
      if (active) unlistenConfirm = stop;
      else stop();
    });
    return () => {
      active = false;
      unlistenTranscript();
      unlistenConfirm();
    };
  }, []);

  useEffect(() => {
    let active = true;
    let unlisten = () => {};
    void listenEngine((event) => {
      if (!active) return;
      if (event.type === "state_changed") {
        const next = event.data as AssistantState;
        setState(next);
        setMutedState(next === "muted");
        if (next === "idle" || next === "muted") {
          busyRef.current = false;
          setStreaming(false);
          setActivity(null);
          setDraftReply("");
          setLiveSources([]);
          setLiveTrace([]);
          setLiveReasoning("");
          pendingTraceRef.current = [];
          pendingPhasesRef.current = [];
          pendingLlmTimingRef.current = undefined;
          sawDeltasRef.current = false;
        }
        if (next === "thinking") {
          busyRef.current = true;
          setStreaming(true);
        }
        if (next === "speaking") {
          setActivity({ label: "Отвечаю", detail: "Озвучиваю ответ…" });
        }
        void applyIslandMode(islandModeRef.current, next);
      } else if (event.type === "audio_level") {
        const data = event.data as { input?: number; output?: number };
        levelRef.current = {
          input: Math.max(0, Math.min(1, data.input ?? 0)),
          output: Math.max(0, Math.min(1, data.output ?? 0)),
        };
      } else if (event.type === "transcript") {
        const data = event.data as {
          text?: string;
          attachments?: string[];
        };
        if (data.text?.trim() || (data.attachments?.length ?? 0) > 0) {
          pendingSourcesRef.current = [];
          pendingTraceRef.current = [];
          pendingPhasesRef.current = [];
          pendingLlmTimingRef.current = undefined;
          sawDeltasRef.current = false;
          busyRef.current = true;
          setActivity({ label: "Думаю", detail: "Понимаю запрос…" });
          setLiveSources([]);
          setLiveTrace([]);
          setLiveReasoning("");
          setDraftReply("");
          setTranscript((current) => [
            ...current.slice(-499),
            {
              role: "user",
              text: data.text ?? "",
              at: Date.now(),
              attachments: data.attachments?.length ? data.attachments : undefined,
            },
          ]);
          setStreaming(true);
        }
      } else if (event.type === "status") {
        const data = event.data as { label?: string; detail?: string };
        if (data.label?.trim()) {
          busyRef.current = true;
          const step = [data.label.trim(), data.detail?.trim()].filter(Boolean).join(": ");
          if (
            step &&
            pendingPhasesRef.current[pendingPhasesRef.current.length - 1] !== step
          ) {
            pendingPhasesRef.current = [...pendingPhasesRef.current, step];
          }
          setActivity({
            label: data.label.trim(),
            detail: data.detail?.trim() || undefined,
          });
          setStreaming(true);
        }
      } else if (event.type === "assistant_reasoning_delta") {
        const delta = String(event.data ?? "");
        if (delta) {
          busyRef.current = true;
          setLiveReasoning((current) => (current + delta).slice(0, 16000));
          setStreaming(true);
        }
      } else if (event.type === "assistant_delta") {
        const delta = String(event.data ?? "");
        if (delta) {
          busyRef.current = true;
          sawDeltasRef.current = true;
          setDraftReply((current) => current + delta);
          setStreaming(true);
        }
      } else if (event.type === "assistant_sentence") {
        const sentence = String(event.data ?? "").trim();
        if (sentence && !sawDeltasRef.current) {
          setDraftReply((current) => (current ? `${current} ${sentence}` : sentence));
        }
      } else if (event.type === "assistant_reply") {
        const data = event.data as {
          text?: string;
          reasoning?: string;
          interrupted?: boolean;
        };
        const sources = pendingSourcesRef.current;
        const trace = pendingTraceRef.current;
        const finalTrace = trace;
        const llmTiming = pendingLlmTimingRef.current;
        pendingSourcesRef.current = [];
        pendingTraceRef.current = [];
        pendingPhasesRef.current = [];
        pendingLlmTimingRef.current = undefined;
        sawDeltasRef.current = false;
        busyRef.current = false;
        setActivity(null);
        setLiveSources([]);
        setLiveTrace([]);
        setLiveReasoning("");
        setDraftReply("");
        setStreaming(false);
        if (data.text?.trim()) {
          setTranscript((current) => [
            ...current.slice(-499),
            {
              role: "assistant",
              text: data.text!,
              at: Date.now(),
              sources: sources.length > 0 ? sources : undefined,
              trace: finalTrace.length > 0 ? finalTrace : undefined,
              reasoning: data.reasoning?.trim() ? data.reasoning : undefined,
              llm_timing: llmTiming,
            },
          ]);
        }
      } else if (event.type === "turn_perf") {
        pendingLlmTimingRef.current = buildLlmTimingFromPerf(event.data);
      } else if (event.type === "tool_started") {
        const data = event.data as { name?: string; detail?: string };
        const detail = data.detail?.trim() || undefined;
        const step = traceForToolStarted(data.name, detail);
        if (step) {
          pendingTraceRef.current = [...pendingTraceRef.current, step];
          setLiveTrace(pendingTraceRef.current);
        }
        if (data.name === "web_search") {
          setActivity({ label: "Ищу в интернете", detail });
        } else if (data.name === "fetch_page") {
          setActivity({ label: "Читаю страницу", detail });
        } else if (data.name === "get_weather") {
          setActivity({ label: "Уточняю погоду", detail });
        } else if (data.name === "see_screen") {
          setActivity({ label: "Смотрю на экран", detail });
        } else if (data.name) {
          setActivity({
            label: actionLabelForTool(data.name),
            detail: detail || "Выполняю действие…",
          });
        }
      } else if (event.type === "tool_finished") {
        const data = event.data as {
          name?: string;
          summary?: string;
          sources?: SourceLink[];
        };
        const summary = data.summary ?? "";
        const step = traceForToolFinished(data.name, summary, data.sources);
        if (step) {
          pendingTraceRef.current = [...pendingTraceRef.current, step];
          setLiveTrace(pendingTraceRef.current);
        }
        if (data.name === "web_search") {
          const found = data.sources ?? [];
          if (found.length > 0) {
            const known = new Set(pendingSourcesRef.current.map((source) => source.url));
            const fresh = found.filter((source) => !known.has(source.url));
            pendingSourcesRef.current = [...pendingSourcesRef.current, ...fresh];
            setLiveSources((current) => {
              const urls = new Set(current.map((source) => source.url));
              return [...current, ...fresh.filter((source) => !urls.has(source.url))];
            });
            setActivity({
              label: `Нашёл ${sourceCountLabel(pendingSourcesRef.current.length)}`,
              detail: "Изучаю источники и готовлю ответ…",
            });
          } else {
            const lower = summary.toLowerCase();
            if (lower.includes("не дал")) {
              setActivity({
                label: "Поиск не дал результатов",
                detail: "Формирую ответ…",
              });
            } else if (lower.includes("ошибка")) {
              setActivity({
                label: "Ошибка поиска",
                detail: summarizeToolResult(summary) || "Формирую ответ…",
              });
            } else {
              setActivity({ label: "Проверяю результаты", detail: "Формирую ответ…" });
            }
          }
        } else if (
          data.name &&
          !["fetch_page", "get_weather", "see_screen"].includes(data.name)
        ) {
          const resultSummary = summarizeToolResult(summary);
          const failed = resultSummary.toLowerCase().includes("ошибка инструмента");
          setActivity({
            label: failed ? "Действие не удалось" : actionLabelForTool(data.name),
            detail: resultSummary || "Готово",
          });
        } else if (data.name === "fetch_page") {
          setActivity({ label: "Страница прочитана", detail: "Анализирую…" });
        }
      } else if (event.type === "barge_mode_changed") {
        const next = event.data as BargeMode;
        setSettings((current) => ({ ...current, barge_mode: next }));
      } else if (event.type === "tts_volume_changed") {
        if (Date.now() > ttsDraggingUntil.current) {
          const value = Number(event.data);
          if (Number.isFinite(value)) {
            setTtsVolumeState(Math.round(Math.max(0, Math.min(1, value)) * 100));
          }
        }
      } else if (event.type === "error") {
        const duringTurn = busyRef.current;
        const message = humanizeError(String(event.data ?? ""));
        busyRef.current = false;
        setActivity(null);
        setLiveSources([]);
        setLiveTrace([]);
        setLiveReasoning("");
        setDraftReply("");
        setStreaming(false);
        pendingSourcesRef.current = [];
        pendingTraceRef.current = [];
        pendingPhasesRef.current = [];
        pendingLlmTimingRef.current = undefined;
        sawDeltasRef.current = false;
        if (duringTurn) {
          setTranscript((current) => [
            ...current.slice(-499),
            { role: "system", text: message, at: Date.now(), trace: undefined },
          ]);
        }
        showNotice(message);
      }
    }).then((stop) => {
      if (active) unlisten = stop;
      else stop();
    });
    return () => {
      active = false;
      unlisten();
    };
  }, [showNotice]);

  useEffect(() => {
    writeIslandMode(islandMode);
    void applyIslandMode(islandMode, state);
  }, [islandMode, state]);

  useEffect(
    () => () => {
      window.clearTimeout(outputTimer.current);
      window.clearTimeout(ttsTimer.current);
    },
    [],
  );

  const persistSettings = useCallback(
    async (next: JarvisSettings) => {
      setSettings(next);
      setIslandModeState(next.island_mode);
      writeIslandMode(next.island_mode);
      try {
        localStorage.setItem(
          "jarvis.sidebar.collapsed",
          next.sidebar_collapsed ? "1" : "0",
        );
      } catch {
        // The desktop store below is the source of truth.
      }
      try {
        const saved = await saveSettings(next);
        setSettings(saved);
      } catch {
        showNotice("Не удалось сохранить настройки.");
      }
    },
    [showNotice],
  );

  const startDownload = useCallback(
    async (id: string) => {
      if (downloading) {
        showNotice("Дождитесь завершения текущего скачивания.");
        return;
      }
      setDownloading(id);
      setDownloadProgress((current) => {
        const next = { ...current };
        delete next[id];
        return next;
      });
      try {
        await downloadModel(id);
      } catch (error) {
        setDownloading((current) => (current === id ? null : current));
        showNotice(String(error));
      }
    },
    [downloading, showNotice],
  );

  const chooseOutput = async (id: string) => {
    const previous = selectedOutput;
    const previousPreferred = settings.preferred_output_device;
    setSelectedOutput(id);
    setSettings((current) => ({ ...current, preferred_output_device: id }));
    setOutputs((current) =>
      current.map((output) => ({ ...output, is_default: output.id === id })),
    );
    try {
      await setAudioOutput(id);
      const next = await listAudioOutputs();
      setOutputs(next);
      const active =
        next.find((output) => output.id === id) ??
        next.find((output) => output.is_default) ??
        next[0];
      if (active) {
        setSelectedOutput(active.id);
        setOutputVolumeState(await getOutputVolume(active.id));
      }
    } catch {
      setSelectedOutput(previous);
      setSettings((current) => ({
        ...current,
        preferred_output_device: previousPreferred,
      }));
      try {
        setOutputs(await listAudioOutputs());
      } catch {
        // Keep the last known list.
      }
      showNotice("Не удалось переключить звук. Попробуйте ещё раз.");
    }
  };

  const changeOutputVolume = (value: number) => {
    setOutputVolumeState(value);
    window.clearTimeout(outputTimer.current);
    outputTimer.current = window.setTimeout(() => {
      void setOutputVolume(value, selectedOutputRef.current || undefined).catch(() =>
        showNotice("Не удалось изменить громкость вывода."),
      );
    }, 100);
  };

  const changeTtsVolume = (value: number) => {
    setTtsVolumeState(value);
    setSettings((current) => ({
      ...current,
      tts: { ...current.tts, volume: Math.max(0, Math.min(100, Math.round(value))) },
    }));
    ttsDraggingUntil.current = Date.now() + 700;
    window.clearTimeout(ttsTimer.current);
    ttsTimer.current = window.setTimeout(() => {
      void setTtsVolume(value).catch(() =>
        showNotice("Не удалось изменить громкость Джарвиса."),
      );
    }, 100);
  };

  const toggleMuted = async () => {
    const next = !muted;
    setMutedState(next);
    try {
      await setMuted(next);
    } catch {
      setMutedState(!next);
      showNotice("Не удалось переключить микрофон.");
    }
  };

  const submit = async (attachments: ChatAttachmentInput[] = []) => {
    if (busyRef.current) {
      showNotice("Дождитесь окончания ответа или нажмите «Прервать».");
      return;
    }
    const text = input.trim();
    if (!text && attachments.length === 0) return;
    setInput("");
    pendingSourcesRef.current = [];
    pendingTraceRef.current = [];
    pendingPhasesRef.current = [];
    pendingLlmTimingRef.current = undefined;
    sawDeltasRef.current = false;
    busyRef.current = true;
    setActivity({ label: "Думаю", detail: "Понимаю запрос…" });
    setLiveSources([]);
    setLiveTrace([]);
    setLiveReasoning("");
    setDraftReply("");
    setStreaming(true);
    try {
      await sendAsk(text, attachments);
    } catch (error) {
      setStreaming(false);
      showNotice(
        typeof error === "string" && error.trim()
          ? error
          : "Не удалось отправить сообщение.",
      );
    }
  };

  const interrupt = async () => {
    pendingSourcesRef.current = [];
    pendingTraceRef.current = [];
    pendingPhasesRef.current = [];
    pendingLlmTimingRef.current = undefined;
    sawDeltasRef.current = false;
    busyRef.current = false;
    setActivity(null);
    setLiveSources([]);
    setLiveTrace([]);
    setLiveReasoning("");
    setDraftReply("");
    setStreaming(false);
    try {
      await interruptTurn();
    } catch {
      showNotice("Не удалось прервать ответ.");
    }
  };

  const answerConfirmation = async (approved: boolean) => {
    const request = confirmRequest;
    if (!request) return;
    setConfirmRequest(null);
    try {
      await resolveConfirmation(request.id, approved);
    } catch {
      showNotice("Запрос подтверждения уже неактуален.");
    }
  };

  const toggleSidebar = () => {
    const next = !collapsed;
    setCollapsed(next);
    try {
      localStorage.setItem("jarvis.sidebar.collapsed", next ? "1" : "0");
    } catch {
      // Keep the in-memory state.
    }
    void persistSettings({ ...settings, sidebar_collapsed: next });
  };

  return (
    <div
      ref={shellRef}
      className="app-shell"
      data-window-visible={windowVisible ? "true" : "false"}
    >
      <div className="ambient-backdrop" aria-hidden="true">
        <div className="ambient-mesh ambient-mesh-a" />
        <div className="ambient-mesh ambient-mesh-b" />
        <div className="ambient-mesh ambient-mesh-c" />
        <div className="ambient-noise" />
      </div>
      <div className="app-frame">
        <TitleBar
          outputs={outputs}
          selectedOutput={selectedOutput}
          outputVolume={outputVolume}
          ttsVolume={ttsVolume}
          onSelectOutput={(id) => void chooseOutput(id)}
          onOutputVolume={changeOutputVolume}
          onTtsVolume={changeTtsVolume}
          maximized={maximized}
          onRefreshVolumes={() => void refreshVolumes()}
          onMinimize={() => void windowMinimize()}
          onToggleMaximize={() =>
            void windowToggleMaximize().then((value) => setMaximized(value))
          }
          onHide={() => void windowHide()}
        />

        <div className="flex min-h-0 flex-1">
          <Sidebar
            view={view}
            collapsed={collapsed}
            onChange={setView}
            onToggle={toggleSidebar}
          />

          <main className="relative min-w-0 flex-1">
            {notice && view === "dialogue" && <div className="notice-toast">{notice}</div>}

            {view === "dialogue" && (
              <DialogueView
                state={state}
                transcript={transcript}
                levelRef={levelRef}
                streaming={streaming}
                activity={activity}
                liveSources={liveSources}
                liveTrace={liveTrace}
                liveReasoning={liveReasoning}
                streamingReply={draftReply}
                suspended={!windowVisible}
                muted={muted}
                input={input}
                onInput={setInput}
                onSubmit={(attachments) => void submit(attachments)}
                onToggleMuted={() => void toggleMuted()}
                onInterrupt={() => void interrupt()}
                onNotice={showNotice}
              />
            )}
            {view === "settings" && (
              <SettingsView
                settings={settings}
                hotkey={hotkey}
                notice={notice}
                outputs={outputs}
                selectedOutput={selectedOutput}
                outputVolume={outputVolume}
                ttsVolume={ttsVolume}
                downloading={downloading}
                downloadProgress={downloadProgress}
                onDownloadModel={(id) => void startDownload(id)}
                onSave={persistSettings}
                onNotice={showNotice}
                onSelectOutput={(id) => void chooseOutput(id)}
                onOutputVolume={changeOutputVolume}
                onTtsVolume={changeTtsVolume}
              />
            )}
          </main>
        </div>
      </div>

      {confirmRequest && (
        <div className="confirm-overlay" role="dialog" aria-modal="true" aria-label={confirmRequest.title}>
          <div className="confirm-card glass-card">
            <span className="section-icon">
              <Icon name="keyboard" className="h-[18px] w-[18px]" />
            </span>
            <h2 className="card-title">{confirmRequest.title}</h2>
            <pre className="confirm-detail">{confirmRequest.detail}</pre>
            <div className="confirm-actions">
              <button
                type="button"
                className="btn-secondary"
                onClick={() => void answerConfirmation(false)}
              >
                Отклонить
              </button>
              <button
                type="button"
                className="btn-primary"
                onClick={() => void answerConfirmation(true)}
              >
                Разрешить
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
