import { useCallback, useEffect, useRef, useState } from "react";
import {
  getOutputVolume,
  getTtsVolume,
  interruptTurn,
  isMainWindowVisible,
  listAudioOutputs,
  listenEngine,
  listenMainVisibility,
  sendAsk,
  setAudioOutput,
  setBargeMode,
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
  type InitialState,
  type IslandMode,
  type SourceLink,
  type ToolActivity,
  type TranscriptEntry,
} from "../lib/ipc";
import {
  applyIslandMode,
  readIslandMode,
  writeIslandMode,
} from "../lib/islandMode";
import type { ViewId } from "../lib/views";
import ComputerView from "./ComputerView";
import DialogueView from "./DialogueView";
import RemindersView from "./RemindersView";
import SettingsView from "./SettingsView";
import Sidebar from "./Sidebar";
import SoundView from "./SoundView";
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
  return "Что-то пошло не так. Попробуйте ещё раз.";
}

function readSidebarState(): boolean {
  try {
    return localStorage.getItem("jarvis.sidebar.collapsed") === "1";
  } catch {
    return false;
  }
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

export default function MainWindow({ initial }: { initial: InitialState }) {
  const [state, setState] = useState<AssistantState>(initial.state);
  const [muted, setMutedState] = useState(initial.muted);
  const [mode, setModeState] = useState<BargeMode>(initial.barge_mode);
  const [transcript, setTranscript] = useState<TranscriptEntry[]>(initial.transcript);
  const [outputs, setOutputs] = useState<AudioOutput[]>(initial.audio_outputs);
  const [selectedOutput, setSelectedOutput] = useState(
    initial.audio_outputs.find((output) => output.is_default)?.id ??
      initial.audio_outputs[0]?.id ??
      "",
  );
  const [outputVolume, setOutputVolumeState] = useState(0);
  const [ttsVolume, setTtsVolumeState] = useState(100);
  const [view, setView] = useState<ViewId>("dialogue");
  const [collapsed, setCollapsed] = useState(readSidebarState);
  const [islandMode, setIslandModeState] = useState<IslandMode>(readIslandMode);
  const [input, setInput] = useState("");
  const [notice, setNotice] = useState("");
  const [streaming, setStreaming] = useState(false);
  const [activity, setActivity] = useState<ToolActivity | null>(null);
  const [windowVisible, setWindowVisible] = useState(true);
  const [reminderRefresh, setReminderRefresh] = useState(0);
  const levelRef = useRef<AudioLevel>(initial.audio_level);
  const pendingSourcesRef = useRef<SourceLink[]>([]);
  const outputTimer = useRef<number | undefined>(undefined);
  const ttsTimer = useRef<number | undefined>(undefined);
  const ttsDraggingUntil = useRef(0);
  const selectedOutputRef = useRef(selectedOutput);
  selectedOutputRef.current = selectedOutput;

  const hotkey = initial.hotkey || "Ctrl+Shift+Space";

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
          list.find((output) => output.is_default) ??
          list.find((output) => output.id === selectedOutputRef.current) ??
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
    if (view === "sound") void refreshVolumes();
  }, [refreshVolumes, view]);

  useEffect(() => {
    let active = true;
    let unlistenVisibility = () => {};
    void isMainWindowVisible().then((visible) => {
      if (active) setWindowVisible(visible);
    });
    void listenMainVisibility((visible) => {
      if (active) setWindowVisible(visible);
    }).then((stop) => {
      if (active) unlistenVisibility = stop;
      else stop();
    });
    return () => {
      active = false;
      unlistenVisibility();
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
          setStreaming(false);
          setActivity(null);
        }
        if (next === "thinking") setStreaming(true);
        void applyIslandMode(readIslandMode(), next);
      } else if (event.type === "audio_level") {
        const data = event.data as { input?: number; output?: number };
        levelRef.current = {
          input: Math.max(0, Math.min(1, data.input ?? 0)),
          output: Math.max(0, Math.min(1, data.output ?? 0)),
        };
      } else if (event.type === "transcript") {
        const data = event.data as { text?: string };
        if (data.text?.trim()) {
          pendingSourcesRef.current = [];
          setActivity(null);
          setTranscript((current) => [
            ...current.slice(-99),
            { role: "user", text: data.text!, at: Date.now() },
          ]);
          setStreaming(true);
        }
      } else if (event.type === "assistant_reply") {
        const data = event.data as { text?: string; interrupted?: boolean };
        const sources = pendingSourcesRef.current;
        pendingSourcesRef.current = [];
        setActivity(null);
        setStreaming(false);
        if (data.text?.trim()) {
          setTranscript((current) => [
            ...current.slice(-99),
            {
              role: "assistant",
              text: data.text!,
              at: Date.now(),
              sources: sources.length > 0 ? sources : undefined,
            },
          ]);
        }
      } else if (event.type === "tool_started") {
        const data = event.data as { name?: string; detail?: string };
        const detail = data.detail?.trim() || undefined;
        if (data.name === "web_search") {
          setActivity({ label: "Ищу в интернете", detail });
        } else if (data.name === "fetch_page") {
          setActivity({ label: "Читаю страницу", detail });
        } else if (data.name) {
          setActivity(null);
        }
      } else if (event.type === "tool_finished") {
        const data = event.data as { name?: string; sources?: SourceLink[] };
        if (data.name === "web_search") {
          const found = data.sources ?? [];
          if (found.length > 0) {
            const known = new Set(pendingSourcesRef.current.map((source) => source.url));
            pendingSourcesRef.current = [
              ...pendingSourcesRef.current,
              ...found.filter((source) => !known.has(source.url)),
            ];
            setActivity({
              label: `Нашёл ${sourceCountLabel(pendingSourcesRef.current.length)}`,
            });
          } else {
            setActivity({ label: "Ничего не нашёл" });
          }
        }
      } else if (event.type === "barge_mode_changed") {
        setModeState(event.data as BargeMode);
      } else if (event.type === "tts_volume_changed") {
        if (Date.now() > ttsDraggingUntil.current) {
          const value = Number(event.data);
          if (Number.isFinite(value)) {
            setTtsVolumeState(Math.round(Math.max(0, Math.min(1, value)) * 100));
          }
        }
      } else if (event.type === "reminder_fired") {
        setReminderRefresh((value) => value + 1);
      } else if (event.type === "error") {
        setActivity(null);
        pendingSourcesRef.current = [];
        showNotice(humanizeError(String(event.data ?? "")));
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
    void applyIslandMode(islandMode, state);
  }, [islandMode, state]);

  useEffect(
    () => () => {
      window.clearTimeout(outputTimer.current);
      window.clearTimeout(ttsTimer.current);
    },
    [],
  );

  const chooseOutput = async (id: string) => {
    setSelectedOutput(id);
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

  const changeMode = async (next: BargeMode) => {
    const previous = mode;
    setModeState(next);
    try {
      await setBargeMode(next);
    } catch {
      setModeState(previous);
      showNotice("Не удалось изменить режим разговора.");
    }
  };

  const changeIslandMode = (next: IslandMode) => {
    setIslandModeState(next);
    writeIslandMode(next);
    void applyIslandMode(next, state);
    showNotice(
      next === "always"
        ? "Островок будет всегда на экране."
        : next === "active"
          ? "Островок появится во время разговора."
          : "Островок скрыт. Вернуть его можно из меню в трее.",
    );
  };

  const submit = async () => {
    const text = input.trim();
    if (!text) return;
    setInput("");
    pendingSourcesRef.current = [];
    setActivity(null);
    setStreaming(true);
    try {
      await sendAsk(text);
    } catch {
      setStreaming(false);
      showNotice("Не удалось отправить сообщение.");
    }
  };

  const interrupt = async () => {
    pendingSourcesRef.current = [];
    setActivity(null);
    setStreaming(false);
    try {
      await interruptTurn();
    } catch {
      showNotice("Не удалось прервать ответ.");
    }
  };

  const toggleSidebar = () => {
    setCollapsed((value) => {
      const next = !value;
      try {
        localStorage.setItem("jarvis.sidebar.collapsed", next ? "1" : "0");
      } catch {
        // Keep the in-memory state.
      }
      return next;
    });
  };

  return (
    <div className="app-shell" data-window-visible={windowVisible ? "true" : "false"}>
      <div className="app-frame">
        <TitleBar
          outputs={outputs}
          selectedOutput={selectedOutput}
          outputVolume={outputVolume}
          ttsVolume={ttsVolume}
          onSelectOutput={(id) => void chooseOutput(id)}
          onOutputVolume={changeOutputVolume}
          onTtsVolume={changeTtsVolume}
          onRefreshVolumes={() => void refreshVolumes()}
          onMinimize={() => void windowMinimize()}
          onToggleMaximize={() => void windowToggleMaximize()}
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
            {notice && view !== "sound" && view !== "settings" && (
              <div className="notice-toast">{notice}</div>
            )}

            {view === "dialogue" && (
              <DialogueView
                state={state}
                transcript={transcript}
                levelRef={levelRef}
                streaming={streaming}
                activity={activity}
                suspended={!windowVisible}
                muted={muted}
                input={input}
                onInput={setInput}
                onSubmit={() => void submit()}
                onToggleMuted={() => void toggleMuted()}
                onInterrupt={() => void interrupt()}
              />
            )}
            {view === "sound" && (
              <SoundView
                outputs={outputs}
                selectedOutput={selectedOutput}
                outputVolume={outputVolume}
                ttsVolume={ttsVolume}
                mode={mode}
                islandMode={islandMode}
                notice={notice}
                onSelectOutput={(id) => void chooseOutput(id)}
                onOutputVolume={changeOutputVolume}
                onTtsVolume={changeTtsVolume}
                onMode={(next) => void changeMode(next)}
                onIslandMode={changeIslandMode}
              />
            )}
            {view === "reminders" && <RemindersView refreshKey={reminderRefresh} />}
            {view === "computer" && <ComputerView onNotice={showNotice} />}
            {view === "settings" && (
              <SettingsView hotkey={hotkey} notice={notice} onNotice={showNotice} />
            )}
          </main>
        </div>
      </div>
    </div>
  );
}
