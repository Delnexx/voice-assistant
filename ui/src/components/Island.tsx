import { useEffect, useRef, useState } from "react";
import {
  listenEngine,
  showMainWindow,
  type AssistantState,
  type InitialState,
} from "../lib/ipc";

const labels: Record<AssistantState, string> = {
  idle: "Готов",
  listening: "Слушаю...",
  thinking: "Думаю...",
  speaking: "Говорю...",
  muted: "Пауза",
};

export default function Island({ initial }: { initial: InitialState }) {
  const [state, setState] = useState<AssistantState>(initial.state);
  const pulseRef = useRef<HTMLSpanElement>(null);
  const haloRef = useRef<HTMLSpanElement>(null);

  useEffect(() => {
    pulseRef.current?.style.setProperty("--level", initial.audio_level.input.toFixed(3));
    haloRef.current?.style.setProperty("--level", initial.audio_level.input.toFixed(3));
  }, [initial.audio_level.input]);

  useEffect(() => {
    let active = true;
    let unlisten = () => {};
    void listenEngine((event) => {
      if (!active) return;
      if (event.type === "state_changed") {
        setState(event.data as AssistantState);
      } else if (event.type === "audio_level") {
        const data = event.data as { input?: number };
        const level = Math.max(0, Math.min(1, data.input ?? 0));
        pulseRef.current?.style.setProperty("--level", level.toFixed(3));
        haloRef.current?.style.setProperty("--level", level.toFixed(3));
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

  const active = state === "listening" || state === "thinking" || state === "speaking";

  return (
    <div
      className="flex h-screen w-screen items-center justify-center bg-transparent p-1"
      onClick={() => void showMainWindow()}
      onKeyDown={(event) => {
        if (event.key === "Enter" || event.key === " ") void showMainWindow();
      }}
      role="button"
      tabIndex={0}
      aria-label="Открыть JARVIS"
    >
      <div className="island-capsule island-shell relative flex h-full w-full items-center gap-3 overflow-hidden rounded-full px-4">
        <span className="relative flex h-5 w-5 items-center justify-center">
          <span
            ref={haloRef}
            className="island-halo absolute inset-0 rounded-full bg-teal-300/30 blur-md"
          />
          <span ref={pulseRef} className="island-pulse relative" />
        </span>
        <span className="min-w-0 flex-1 truncate text-[13px] font-medium tracking-wide text-slate-100">
          {labels[state]}
        </span>
        <span
          className={`rounded-full border px-2 py-0.5 text-[9px] font-semibold uppercase tracking-[0.22em] ${
            active
              ? "border-teal-300/30 bg-teal-300/10 text-teal-200"
              : "border-slate-500/20 bg-slate-500/10 text-slate-400"
          }`}
        >
          {active ? "live" : "jarvis"}
        </span>
      </div>
    </div>
  );
}
