import { useEffect, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import Island from "./components/Island";
import MainWindow from "./components/MainWindow";
import { getInitialStateSafe, type InitialState } from "./lib/ipc";

type View = "island" | "main";

function initialView(): View {
  return new URLSearchParams(window.location.search).get("window") === "island"
    ? "island"
    : "main";
}

export default function App() {
  const [view, setView] = useState<View>(initialView);
  const [initial, setInitial] = useState<InitialState | null>(null);

  useEffect(() => {
    document.body.className = view === "island" ? "island-window" : "main-window";
  }, [view]);

  useEffect(() => {
    let active = true;
    try {
      const label = getCurrentWindow().label;
      if (active) setView(label === "island" ? "island" : "main");
    } catch {
      // Browser preview without Tauri IPC keeps the query-string view.
    }
    void getInitialStateSafe().then((state) => {
      if (active) setInitial(state);
    });
    return () => {
      active = false;
    };
  }, []);

  if (!initial) {
    return (
      <div
        className={`h-screen w-screen ${
          view === "island" ? "bg-transparent" : "bg-[#060a14]"
        }`}
      />
    );
  }

  return view === "island" ? (
    <Island initial={initial} />
  ) : (
    <MainWindow initial={initial} />
  );
}
