import { FormEvent, useEffect, useMemo, useRef, useState } from "react";
import {
  interruptTurn,
  listAudioOutputs,
  listenEngine,
  sendAsk,
  setAudioOutput,
  setBargeMode,
  setMuted,
  showMainWindow,
  windowHide,
  windowMinimize,
  windowToggleMaximize,
  type AssistantState,
  type AudioOutput,
  type BargeMode,
  type InitialState,
  type TranscriptEntry,
} from "../lib/ipc";

const stateLabels: Record<AssistantState, string> = {
  idle: "Готов",
  listening: "Слушаю",
  thinking: "Думаю",
  speaking: "Говорю",
  muted: "Пауза",
};

const stateTone: Record<AssistantState, string> = {
  idle: "border-slate-500/30 bg-slate-500/10 text-slate-300",
  listening: "border-teal-300/40 bg-teal-300/10 text-teal-200",
  thinking: "border-amber-300/40 bg-amber-300/10 text-amber-200",
  speaking: "border-sky-300/40 bg-sky-300/10 text-sky-200",
  muted: "border-rose-300/30 bg-rose-300/10 text-rose-200",
};

function outputLabel(output: AudioOutput): string {
  const adapter = output.adapter ? ` · ${output.adapter}` : "";
  return `${output.name}${adapter}${output.is_default ? " · default" : ""}`;
}

export default function MainWindow({ initial }: { initial: InitialState }) {
  const [assistantState, setAssistantState] = useState<AssistantState>(initial.state);
  const [muted, setMutedState] = useState(initial.muted);
  const [mode, setModeState] = useState<BargeMode>(initial.barge_mode);
  const [transcript, setTranscript] = useState<TranscriptEntry[]>(initial.transcript);
  const [outputs, setOutputs] = useState<AudioOutput[]>(initial.audio_outputs);
  const [selectedOutput, setSelectedOutput] = useState(
    initial.audio_outputs.find((output) => output.is_default)?.id ?? "",
  );
  const [input, setInput] = useState("");
  const [error, setError] = useState("");
  const [level, setLevel] = useState(initial.audio_level);
  const transcriptRef = useRef<HTMLDivElement>(null);

  const hotkey = initial.hotkey || "Ctrl+Shift+Space";
  const isBusy =
    assistantState === "thinking" || assistantState === "speaking" || assistantState === "listening";

  const refreshOutputs = async () => {
    try {
      const next = await listAudioOutputs();
      setOutputs(next);
      if (!next.some((output) => output.id === selectedOutput)) {
        setSelectedOutput(next.find((output) => output.is_default)?.id ?? next[0]?.id ?? "");
      }
    } catch (err) {
      setError(String(err));
    }
  };

  useEffect(() => {
    if (initial.audio_outputs.length === 0) void refreshOutputs();
  }, []);

  useEffect(() => {
    if (transcriptRef.current) {
      transcriptRef.current.scrollTop = transcriptRef.current.scrollHeight;
    }
  }, [transcript]);

  useEffect(() => {
    let active = true;
    let unlisten = () => {};
    void listenEngine((event) => {
      if (!active) return;
      if (event.type === "state_changed") {
        setAssistantState(event.data as AssistantState);
        setMutedState(event.data === "muted");
      } else if (event.type === "transcript") {
        const data = event.data as { text?: string };
        if (data.text) {
          setTranscript((current) => [
            ...current.slice(-79),
            { role: "user", text: data.text!, at: Date.now() },
          ]);
        }
      } else if (event.type === "assistant_reply") {
        const data = event.data as { text?: string };
        if (data.text) {
          setTranscript((current) => [
            ...current.slice(-79),
            { role: "assistant", text: data.text!, at: Date.now() },
          ]);
        }
      } else if (event.type === "barge_mode_changed") {
        setModeState(event.data as BargeMode);
      } else if (event.type === "audio_level") {
        const next = event.data as { input?: number; output?: number };
        const value = {
          input: Math.max(0, Math.min(1, next.input ?? 0)),
          output: Math.max(0, Math.min(1, next.output ?? 0)),
        };
        setLevel(value);
      } else if (event.type === "error") {
        setError(String(event.data ?? "unknown error"));
      }
    }).then((stop) => {
      if (active) unlisten = stop;
      else stop();
    });
    return () => {
      active = false;
      unlisten();
    };
  }, []);

  const toggleMuted = async () => {
    const next = !muted;
    try {
      await setMuted(next);
      setMutedState(next);
    } catch (err) {
      setError(String(err));
    }
  };

  const toggleMode = async () => {
    const next: BargeMode = mode === "classic" ? "live" : "classic";
    try {
      await setBargeMode(next);
      setModeState(next);
    } catch (err) {
      setError(String(err));
    }
  };

  const submit = async (event: FormEvent) => {
    event.preventDefault();
    const text = input.trim();
    if (!text) return;
    setInput("");
    setError("");
    try {
      await sendAsk(text);
    } catch (err) {
      setError(String(err));
    }
  };

  const chooseOutput = async (id: string) => {
    setSelectedOutput(id);
    setError("");
    try {
      await setAudioOutput(id);
      await refreshOutputs();
    } catch (err) {
      setError(String(err));
    }
  };

  const levelStyle = useMemo(
    () => ({ width: `${Math.max(2, level.input * 100)}%` }),
    [level.input],
  );

  return (
    <div className="flex h-screen min-h-[560px] flex-col bg-[#080D1A] text-slate-100">
      <header
        data-tauri-drag-region
        className="flex h-12 shrink-0 items-center gap-3 border-b border-slate-800/80 bg-[#080D1A]/95 px-4"
      >
        <div className="flex items-center gap-2" data-tauri-drag-region>
          <span className="h-2 w-2 rounded-full bg-teal-300 shadow-[0_0_12px_rgba(94,234,212,0.9)]" />
          <span className="text-[13px] font-semibold tracking-[0.18em] text-slate-200">
            JARVIS
          </span>
          <span className="rounded-full border border-slate-700/70 px-2 py-0.5 text-[9px] uppercase tracking-[0.18em] text-slate-500">
            desktop
          </span>
        </div>

        <div className="mx-auto flex min-w-0 flex-1 items-center justify-center px-4" data-tauri-drag-region>
          <label className="flex min-w-0 max-w-[560px] flex-1 items-center gap-2 text-[11px] text-slate-500">
            <span className="hidden shrink-0 sm:inline">Вывод</span>
            <select
              className="min-w-0 flex-1 truncate rounded-lg border border-slate-800 bg-slate-900/70 px-3 py-1.5 text-[11px] text-slate-300 outline-none focus:border-teal-400/50"
              value={selectedOutput}
              onChange={(event) => void chooseOutput(event.target.value)}
            >
              {outputs.length === 0 ? (
                <option value="">Нет устройств вывода</option>
              ) : (
                outputs.map((output) => (
                  <option key={output.id} value={output.id}>
                    {outputLabel(output)}
                  </option>
                ))
              )}
            </select>
          </label>
        </div>

        <div className="flex shrink-0 items-center gap-1">
          <button className="titlebar-button" onClick={() => void windowMinimize()} aria-label="Свернуть">
            —
          </button>
          <button
            className="titlebar-button"
            onClick={() => void windowToggleMaximize()}
            aria-label="Развернуть"
          >
            □
          </button>
          <button
            className="titlebar-button close"
            onClick={() => void windowHide()}
            aria-label="Скрыть"
          >
            ×
          </button>
        </div>
      </header>

      <main className="grid min-h-0 flex-1 grid-cols-[minmax(0,1fr)_300px] gap-4 p-4">
        <section className="flex min-h-0 flex-col rounded-2xl border border-slate-800/80 bg-slate-950/45">
          <div className="flex items-center justify-between border-b border-slate-800/70 px-4 py-3">
            <div>
              <p className="text-[10px] uppercase tracking-[0.2em] text-slate-500">Диалог</p>
              <p className="mt-0.5 text-[13px] text-slate-300">
                {isBusy ? stateLabels[assistantState] + "..." : "Готов к команде"}
              </p>
            </div>
            <span className={`rounded-full border px-2.5 py-1 text-[10px] font-semibold uppercase tracking-[0.16em] ${stateTone[assistantState]}`}>
              {stateLabels[assistantState]}
            </span>
          </div>

          <div ref={transcriptRef} className="transcript-scroll min-h-0 flex-1 space-y-3 overflow-y-auto px-4 py-4">
            {transcript.length === 0 ? (
              <div className="flex h-full min-h-[220px] items-center justify-center text-center">
                <div>
                  <p className="text-sm text-slate-400">Скажи «Джарвис» или напиши команду.</p>
                  <p className="mt-1 text-[11px] text-slate-600">
                    Транскрипт и ответы появятся здесь.
                  </p>
                </div>
              </div>
            ) : (
              transcript.map((entry, index) => (
                <div
                  key={`${entry.at}-${index}`}
                  className={`flex ${entry.role === "user" ? "justify-end" : "justify-start"}`}
                >
                  <div
                    className={`max-w-[82%] rounded-2xl px-3.5 py-2.5 text-[13px] leading-relaxed ${
                      entry.role === "user"
                        ? "rounded-br-md bg-teal-400/10 text-teal-50 ring-1 ring-teal-300/15"
                        : entry.role === "system"
                          ? "rounded-bl-md bg-rose-400/10 text-rose-100 ring-1 ring-rose-300/15"
                          : "rounded-bl-md bg-slate-800/70 text-slate-200 ring-1 ring-slate-700/60"
                    }`}
                  >
                    <p className="mb-1 text-[9px] uppercase tracking-[0.18em] opacity-50">
                      {entry.role === "user" ? "ты" : entry.role === "assistant" ? "jarvis" : "system"}
                    </p>
                    {entry.text}
                  </div>
                </div>
              ))
            )}
          </div>

          <form onSubmit={submit} className="border-t border-slate-800/70 p-3">
            <div className="flex items-center gap-2 rounded-xl border border-slate-800 bg-slate-900/70 px-3 py-2 focus-within:border-teal-400/40">
              <input
                value={input}
                onChange={(event) => setInput(event.target.value)}
                placeholder="Напиши команду или вопрос..."
                className="min-w-0 flex-1 bg-transparent text-[13px] text-slate-100 outline-none placeholder:text-slate-600"
              />
              <button
                type="submit"
                className="rounded-lg bg-teal-300 px-3 py-1.5 text-[11px] font-semibold text-slate-950 transition hover:bg-teal-200 disabled:cursor-not-allowed disabled:opacity-40"
                disabled={!input.trim()}
              >
                Отправить
              </button>
            </div>
            {error && <p className="mt-2 line-clamp-2 text-[11px] text-rose-300">{error}</p>}
          </form>
        </section>

        <aside className="flex min-h-0 flex-col gap-3">
          <div className="rounded-2xl border border-slate-800/80 bg-slate-950/45 p-4">
            <div className="flex items-center justify-between">
              <p className="text-[10px] uppercase tracking-[0.2em] text-slate-500">Состояние</p>
              <span className={`rounded-full border px-2 py-0.5 text-[9px] uppercase tracking-[0.16em] ${stateTone[assistantState]}`}>
                {stateLabels[assistantState]}
              </span>
            </div>
            <div className="mt-4 h-1.5 overflow-hidden rounded-full bg-slate-800">
              <span
                className="block h-full rounded-full bg-teal-300 transition-[width] duration-75"
                style={levelStyle}
              />
            </div>
            <p className="mt-2 text-[10px] text-slate-500">
              вход {(level.input * 100).toFixed(0)}% · выход {(level.output * 100).toFixed(0)}%
            </p>
          </div>

          <div className="rounded-2xl border border-slate-800/80 bg-slate-950/45 p-4">
            <p className="text-[10px] uppercase tracking-[0.2em] text-slate-500">Управление</p>
            <div className="mt-3 grid grid-cols-2 gap-2">
              <button
                onClick={() => void toggleMuted()}
                className="rounded-xl border border-slate-700/80 bg-slate-900/60 px-3 py-2.5 text-left text-[11px] text-slate-300 transition hover:border-slate-500 hover:text-white"
              >
                {muted ? "Включить микрофон" : "Пауза микрофона"}
              </button>
              <button
                onClick={() => void toggleMode()}
                className="rounded-xl border border-slate-700/80 bg-slate-900/60 px-3 py-2.5 text-left text-[11px] text-slate-300 transition hover:border-teal-400/40 hover:text-white"
              >
                {mode === "classic" ? "Обычный режим" : "Живой диалог"}
              </button>
            </div>
            <button
              onClick={() => void interruptTurn()}
              className="mt-2 w-full rounded-xl border border-rose-400/20 bg-rose-400/5 px-3 py-2 text-[11px] text-rose-200/80 transition hover:border-rose-300/40 hover:text-rose-100"
            >
              Прервать ответ
            </button>
          </div>

          <div className="rounded-2xl border border-slate-800/80 bg-slate-950/45 p-4">
            <p className="text-[10px] uppercase tracking-[0.2em] text-slate-500">Горячая клавиша</p>
            <p className="mt-2 rounded-lg border border-slate-800 bg-slate-900/60 px-3 py-2 font-mono text-[11px] text-slate-300">
              {hotkey}
            </p>
            <p className="mt-2 text-[10px] leading-relaxed text-slate-600">
              Показать/скрыть окно или прервать текущий ответ.
            </p>
          </div>

          <div className="mt-auto rounded-2xl border border-slate-800/60 bg-slate-950/30 px-4 py-3 text-[10px] text-slate-600">
            <button
              className="text-slate-500 transition hover:text-teal-200"
              onClick={() => void showMainWindow()}
            >
              JARVIS desktop shell
            </button>
          </div>
        </aside>
      </main>
    </div>
  );
}
