import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { useI18n, type Translate } from "../lib/i18n";
import {
  listenEngine,
  showMainWindow,
  type AssistantState,
  type InitialState,
  type IslandMode,
} from "../lib/ipc";
import {
  ISLAND_MODE_EVENT,
  applyIslandMode,
  readIslandMode,
} from "../lib/islandMode";

function stateLabel(state: AssistantState, t: Translate): string {
  switch (state) {
    case "idle":
      return t("Ready", "Готов");
    case "listening":
      return t("Listening...", "Слушаю...");
    case "thinking":
      return t("Thinking...", "Думаю...");
    case "speaking":
      return t("Speaking...", "Говорю...");
    case "muted":
      return t("Paused", "Пауза");
  }
}

export default function Island({ initial }: { initial: InitialState }) {
  const { t } = useI18n();
  const [state, setState] = useState<AssistantState>(initial.state);
  const rootRef = useRef<HTMLDivElement>(null);
  const stateRef = useRef<AssistantState>(initial.state);

  useEffect(() => {
    const apply = (nextState: AssistantState) => {
      void applyIslandMode(readIslandMode(), nextState);
    };
    apply(initial.state);

    const onMode = () => apply(stateRef.current);
    const onStorage = (event: StorageEvent) => {
      if (event.key === "jarvis.island.mode") onMode();
    };
    let stopTauriMode = () => {};
    void listen<IslandMode>("jarvis://island-mode", (event) => {
      void applyIslandMode(event.payload, stateRef.current);
    })
      .then((stop) => {
        stopTauriMode = stop;
      })
      .catch(() => {});
    window.addEventListener(ISLAND_MODE_EVENT, onMode);
    window.addEventListener("storage", onStorage);
    return () => {
      stopTauriMode();
      window.removeEventListener(ISLAND_MODE_EVENT, onMode);
      window.removeEventListener("storage", onStorage);
    };
  }, [initial.state]);

  useEffect(() => {
    let active = true;
    let unlisten = () => {};
    void listenEngine((event) => {
      if (!active) return;
      if (event.type === "state_changed") {
        const next = event.data as AssistantState;
        stateRef.current = next;
        setState(next);
        void applyIslandMode(readIslandMode(), next);
      } else if (event.type === "audio_level") {
        const data = event.data as { input?: number; output?: number };
        const level = Math.max(
          0,
          Math.min(1, Math.max(data.input ?? 0, (data.output ?? 0) * 0.9)),
        );
        rootRef.current?.style.setProperty("--level", level.toFixed(3));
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
    <div ref={rootRef} className="island-root">
      <div className={`island-glow ${active ? "is-active" : ""}`} />
      <button
        type="button"
        className={`island-capsule ${active ? "is-active" : ""} state-${state}`}
        onClick={() => void showMainWindow()}
        aria-label={t("Open JARVIS", "Открыть JARVIS")}
      >
        <span className="island-orb">
          <span className="island-halo" />
          <span className="island-pulse" />
        </span>
        <span className="min-w-0 flex-1 truncate text-left text-[12.5px] font-medium tracking-[0.01em] text-[#f3f4f6]">
          {stateLabel(state, t)}
        </span>
        <span className={`island-level ${active ? "is-active" : ""}`}>
          <span />
          <span />
          <span />
        </span>
      </button>
    </div>
  );
}
