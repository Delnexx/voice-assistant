import { useState } from "react";
import type { AudioOutput, DownloadProgress, JarvisSettings } from "../lib/ipc";
import { Icon } from "./Icon";
import PageHeader from "./PageHeader";
import ApiKeysTab from "./settings/ApiKeysTab";
import ModelsTab from "./settings/ModelsTab";
import ServicesTab from "./settings/ServicesTab";
import SoundTab from "./settings/SoundTab";
import SystemTab from "./settings/SystemTab";

type TabId = "models" | "sound" | "keys" | "services" | "system";

const tabs: { id: TabId; label: string; icon: Parameters<typeof Icon>[0]["name"] }[] = [
  { id: "models", label: "Модели", icon: "spark" },
  { id: "sound", label: "Звук и речь", icon: "volume" },
  { id: "keys", label: "API-ключи", icon: "key" },
  { id: "services", label: "Сервисы", icon: "service" },
  { id: "system", label: "Система и ПК", icon: "computer" },
];

export default function SettingsView({
  settings,
  hotkey,
  notice,
  outputs,
  selectedOutput,
  outputVolume,
  ttsVolume,
  downloading,
  downloadProgress,
  onDownloadModel,
  onSave,
  onNotice,
  onSelectOutput,
  onOutputVolume,
  onTtsVolume,
}: {
  settings: JarvisSettings;
  hotkey: string;
  notice?: string;
  outputs: AudioOutput[];
  selectedOutput: string;
  outputVolume: number;
  ttsVolume: number;
  downloading: string | null;
  downloadProgress: Record<string, DownloadProgress>;
  onDownloadModel: (id: string) => void;
  onSave: (settings: JarvisSettings) => Promise<void>;
  onNotice: (message: string) => void;
  onSelectOutput: (id: string) => void;
  onOutputVolume: (value: number) => void;
  onTtsVolume: (value: number) => void;
}) {
  const [tab, setTab] = useState<TabId>("models");

  return (
    <div className="scrollbar-soft h-full overflow-y-auto px-6 py-6 lg:px-8 lg:py-7">
      <div className="settings-container">
        <PageHeader
          title="Настройки"
          description="Модели, звук, ключи доступа и подключённые сервисы — всё в одном месте."
        />

        {notice && <div className="notice-banner mb-5">{notice}</div>}

        <div className="settings-tabs" role="tablist" aria-label="Разделы настроек">
          {tabs.map((item) => (
            <button
              key={item.id}
              type="button"
              role="tab"
              aria-selected={tab === item.id}
              className={`settings-tab ${tab === item.id ? "is-active" : ""}`}
              onClick={() => setTab(item.id)}
            >
              <Icon name={item.icon} className="h-[15px] w-[15px]" />
              <span>{item.label}</span>
            </button>
          ))}
        </div>

        {tab === "models" && (
          <ModelsTab
            settings={settings}
            downloading={downloading}
            downloadProgress={downloadProgress}
            onDownloadModel={onDownloadModel}
            onSave={onSave}
            onNotice={onNotice}
          />
        )}
        {tab === "sound" && (
          <SoundTab
            settings={settings}
            outputs={outputs}
            selectedOutput={selectedOutput}
            outputVolume={outputVolume}
            ttsVolume={ttsVolume}
            onSave={onSave}
            onSelectOutput={onSelectOutput}
            onOutputVolume={onOutputVolume}
            onTtsVolume={onTtsVolume}
          />
        )}
        {tab === "keys" && <ApiKeysTab onNotice={onNotice} />}
        {tab === "services" && (
          <ServicesTab settings={settings} onSave={onSave} onNotice={onNotice} />
        )}
        {tab === "system" && (
          <SystemTab
            settings={settings}
            hotkey={hotkey}
            onSave={onSave}
            onNotice={onNotice}
          />
        )}
      </div>
    </div>
  );
}
