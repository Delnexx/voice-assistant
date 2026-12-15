import { useEffect, useRef, useState } from "react";
import { useI18n, type Translate } from "../lib/i18n";
import type { AudioOutput } from "../lib/ipc";
import { Icon } from "./Icon";
import { VolumeSlider } from "./VolumeSlider";

interface TitleBarProps {
  outputs: AudioOutput[];
  selectedOutput: string;
  outputVolume: number;
  ttsVolume: number;
  maximized: boolean;
  onSelectOutput: (id: string) => void;
  onOutputVolume: (value: number) => void;
  onTtsVolume: (value: number) => void;
  onRefreshVolumes: () => void;
  onMinimize: () => void;
  onToggleMaximize: () => void;
  onHide: () => void;
}

function humanDeviceName(name: string, t: Translate): string {
  const clean = name.replace(/\s*\([^)]*\)\s*/g, " ").replace(/\s+/g, " ").trim();
  const lower = clean.toLowerCase();
  if (lower.includes("headphone") || lower.includes("headset") || lower.includes("наушник")) {
    return t("Headphones", "Наушники");
  }
  if (lower.includes("speaker") || lower.includes("колонк")) return t("Output", "Вывод");
  if (lower.includes("monitor") || lower.includes("display") || lower.includes("монитор")) {
    return t("Monitor", "Монитор");
  }
  return clean || t("Output device", "Устройство вывода");
}

export default function TitleBar({
  outputs,
  selectedOutput,
  outputVolume,
  ttsVolume,
  maximized,
  onSelectOutput,
  onOutputVolume,
  onTtsVolume,
  onRefreshVolumes,
  onMinimize,
  onToggleMaximize,
  onHide,
}: TitleBarProps) {
  const { t } = useI18n();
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
  const label = active ? humanDeviceName(active.name, t) : t("No devices", "Нет устройств");

  return (
    <header className="titlebar" data-tauri-drag-region>
      <div className="titlebar-inner" data-tauri-drag-region>
        <div className="titlebar-brand" data-tauri-drag-region>
          <span className="mini-orb" />
          <span className="titlebar-wordmark">JARVIS</span>
        </div>

        <div className="titlebar-drag" data-tauri-drag-region />

        <div className="titlebar-actions">
          <div className="titlebar-device-wrap" ref={popoverRef}>
            <button
              type="button"
              className={`titlebar-device ${open ? "is-open" : ""}`}
              onClick={() => {
                setOpen((value) => !value);
                onRefreshVolumes();
              }}
              aria-expanded={open}
              aria-label={t("Output device and volume", "Устройство вывода и громкость")}
            >
              <Icon name="speaker" className="h-[15px] w-[15px]" />
              <span className="titlebar-device-label">{label}</span>
              <Icon name="chevronDown" className="h-[13px] w-[13px] opacity-60" />
            </button>

            {open && (
              <div className="glass-popover titlebar-popover">
                <p className="popover-label">{t("Output device", "Устройство вывода")}</p>
                <div className="scrollbar-soft mt-2 max-h-[184px] space-y-1 overflow-y-auto pr-1">
                  {outputs.length === 0 && (
                    <p className="rounded-xl border border-white/[0.06] bg-white/[0.025] px-3 py-2.5 text-[12px] text-[#9ca3af]">
                      {t("No devices found yet", "Устройства пока не найдены")}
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
                          <span className="block truncate text-[12.5px] text-[#f3f4f6]">
                            {output.name}
                          </span>
                          <span className="mt-0.5 block truncate text-[11px] text-[#9ca3af]">
                            {output.adapter || t("System device", "Системное устройство")}
                          </span>
                        </span>
                        {selected && <Icon name="check" className="h-4 w-4 text-[#8be9ff]" />}
                      </button>
                    );
                  })}
                </div>

                <div className="mt-4 space-y-4 border-t border-white/[0.08] pt-4">
                  <VolumeSlider
                    label={t("Output volume", "Громкость вывода")}
                    value={outputVolume}
                    onChange={onOutputVolume}
                    disabled={outputs.length === 0}
                  />
                  <VolumeSlider
                    label={t("Jarvis volume", "Громкость Джарвиса")}
                    value={ttsVolume}
                    onChange={onTtsVolume}
                  />
                </div>
              </div>
            )}
          </div>

          <span className="titlebar-divider" aria-hidden="true" />

          <div className="titlebar-controls">
            <button
              type="button"
              className="titlebar-button"
              onClick={onMinimize}
              aria-label={t("Minimize", "Свернуть")}
              title={t("Minimize", "Свернуть")}
            >
              <Icon name="minimize" className="h-4 w-4" />
            </button>
            <button
              type="button"
              className="titlebar-button"
              onClick={onToggleMaximize}
              aria-label={maximized ? t("Restore", "Восстановить") : t("Maximize", "Развернуть")}
              title={maximized ? t("Restore", "Восстановить") : t("Maximize", "Развернуть")}
            >
              <Icon name={maximized ? "restore" : "maximize"} className="h-3.5 w-3.5" />
            </button>
            <button
              type="button"
              className="titlebar-button close"
              onClick={onHide}
              aria-label={t("Hide to tray", "Скрыть в трей")}
              title={t("Hide to tray", "Скрыть в трей")}
            >
              <Icon name="close" className="h-4 w-4" />
            </button>
          </div>
        </div>
      </div>
    </header>
  );
}
