import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import Island from "./components/Island";
import MainWindow from "./components/MainWindow";
import {
  I18nProvider,
  normalizeLanguage,
  type AppLanguage,
} from "./lib/i18n";
import {
  getInitialStateSafe,
  listenSettingsChanged,
  type InitialState,
} from "./lib/ipc";

type View = "island" | "main";

function initialView(): View {
  return new URLSearchParams(window.location.search).get("window") === "island"
    ? "island"
    : "main";
}

export default function App() {
  const [view, setView] = useState<View>(initialView);
  const [initial, setInitial] = useState<InitialState | null>(null);
  const [language, setLanguage] = useState<AppLanguage>("en-US");

  useEffect(() => {
    document.body.className = view === "island" ? "island-window" : "main-window";
  }, [view]);

  useEffect(() => {
    document.documentElement.lang = language;
  }, [language]);

  useEffect(() => {
    let active = true;
    let stopSettings: (() => void) | undefined;
    try {
      const label = getCurrentWindow().label;
      if (active) setView(label === "island" ? "island" : "main");
    } catch {
      // Browser preview without Tauri IPC keeps the query-string view.
    }
    void getInitialStateSafe().then((state) => {
      if (!active) return;
      setInitial(state);
      setLanguage(normalizeLanguage(state.settings.language));
    });
    void listenSettingsChanged((settings) => {
      if (active) setLanguage(normalizeLanguage(settings.language));
    }).then((stop) => {
      if (active) stopSettings = stop;
      else stop();
    });
    return () => {
      active = false;
      stopSettings?.();
    };
  }, []);

  if (!initial) {
    return (
      <div
        className={`h-screen w-screen ${
          view === "island" ? "bg-transparent" : "bg-[#07090e]"
        }`}
      />
    );
  }

  return (
    <I18nProvider language={language}>
      {view === "island" ? (
        <Island initial={initial} />
      ) : (
        <MainWindow initial={initial} />
      )}
    </I18nProvider>
  );
}
