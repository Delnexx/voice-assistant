import { useEffect, useRef, useState } from "react";
import type { AudioOutput } from "../lib/ipc";
import { Icon } from "./Icon";
import { VolumeSlider } from "./VolumeSlider";

interface TitleBarProps {
  outputs: AudioOutput[];
  selectedOutput: string;
  outputVolume: number;
  ttsVolume: number;
  onSelectOutput: (id: string) => void;
  onOutputVolume: (value: number) => void;
  onTtsVolume: (value: number) => void;
  onRefreshVolumes: () => void;
  onMinimize: () => void;
  onToggleMaximize: () => void;
  onHide: () => void;
}

function humanDeviceName(name: string): string {
  const clean = name.replace(/\s*\([^)]*\)\s*/g, " ").replace(/\s+/g, " ").trim();
  const lower = clean.toLowerCase();
  if (lower.includes("headphone") || lower.includes("headset") || lower.includes("наушник")) {
    return "Наушники";
  }
  if (lower.includes("speaker") || lower.includes("колонк")) return "Колонки";
  if (lower.includes("monitor") || lower.includes("display") || lower.includes("монитор")) {
    return "Монитор";
  }
  return clean || "Устройство вывода";
}

export default function TitleBar({
  outputs,
  selectedOutput,
  outputVolume,
  ttsVolume,
  onSelectOutput,
  onOutputVolume,
  onTtsVolume,
  onRefreshVolumes,
  onMinimize,
  onToggleMaximize,
  onHide,
}: TitleBarProps) {
  const [open, setOpen] = useState(false);
  const popoverRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (!popoverRef.current?.contains(event.target as Node)) setOpen(false);
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") setOpen(false);
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  const active =
    outputs.find((output) => output.id === selectedOutput) ??
    outputs.find((output) => output.is_default) ??
    outputs[0];
  const label = active ? humanDeviceName(active.name) : "Нет устройств";

  return (
    <header className="titlebar" data-tauri-drag-region>
      <div className="relative z-10 flex h-full w-full items-center gap-3 px-4" data-tauri-drag-region>
        <div className="flex min-w-0 items-center gap-2.5" data-tauri-drag-region>
          <span className="mini-orb" />
          <span className="text-[12px] font-semibold tracking-[0.22em] text-slate-100/90">
            JARVIS
          </span>
        </div>

        <div className="pointer-events-none flex min-w-0 flex-1 justify-center px-4">
          <div className="relative pointer-events-auto" ref={popoverRef}>
            <button
              type="button"
              className={`titlebar-device ${open ? "is-open" : ""}`}
              onClick={() => {
                setOpen((value) => !value);
                onRefreshVolumes();
              }}
              aria-expanded={open}
              aria-label="Устройство вывода и громкость"
            >
              <Icon name="speaker" className="h-[15px] w-[15px] text-cyan-100/75" />
              <span className="max-w-[190px] truncate">{label}</span>
              <Icon name="chevronDown" className="h-[13px] w-[13px] opacity-55" />
            </button>

            {open && (
              <div className="glass-popover absolute left-1/2 top-[calc(100%+10px)] w-[344px] -translate-x-1/2 p-4">
                <p className="text-[10px] font-medium uppercase tracking-[0.18em] text-slate-500">
                  Устройство вывода
                </p>
                <div className="scrollbar-soft mt-2 max-h-[170px] space-y-1 overflow-y-auto pr-1">
                  {outputs.length === 0 && (
                    <p className="rounded-xl border border-white/[0.06] bg-white/[0.025] px-3 py-2.5 text-[11px] text-slate-500">
                      Устройства пока не найдены
                    </p>
                  )}
                  {outputs.map((output) => {
                    const selected = output.id === selectedOutput;
                    return (
                      <button
                        key={output.id}
                        type="button"
                        className={`device-row ${selected ? "is-selected" : ""}`}
                        onClick={() => onSelectOutput(output.id)}
                      >
                        <span className="min-w-0 flex-1 text-left">
                          <span className="block truncate text-[11.5px] text-slate-200">
                            {output.name}
                          </span>
                          <span className="mt-0.5 block truncate text-[9.5px] text-slate-500">
                            {output.adapter || "Системное устройство"}
                          </span>
                        </span>
                        {selected && <Icon name="check" className="h-4 w-4 text-cyan-200" />}
                      </button>
                    );
                  })}
                </div>

                <div className="mt-4 space-y-4 border-t border-white/[0.06] pt-4">
                  <VolumeSlider
                    label="Громкость вывода"
                    value={outputVolume}
                    onChange={onOutputVolume}
                    disabled={outputs.length === 0}
                  />
                  <VolumeSlider
                    label="Громкость Джарвиса"
                    value={ttsVolume}
                    onChange={onTtsVolume}
                  />
                </div>
              </div>
            )}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-0.5">
          <button
            type="button"
            className="titlebar-button"
            onClick={onMinimize}
            aria-label="Свернуть"
            title="Свернуть"
          >
            <Icon name="minimize" className="h-4 w-4" />
          </button>
          <button
            type="button"
            className="titlebar-button"
            onClick={onToggleMaximize}
            aria-label="Развернуть"
            title="Развернуть"
          >
            <Icon name="maximize" className="h-3.5 w-3.5" />
          </button>
          <button
            type="button"
            className="titlebar-button close"
            onClick={onHide}
            aria-label="Скрыть в трей"
            title="Скрыть в трей"
          >
            <Icon name="close" className="h-4 w-4" />
          </button>
        </div>
      </div>
    </header>
  );
}
