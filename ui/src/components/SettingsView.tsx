import { useState } from "react";
import { useI18n } from "../lib/i18n";
import type { AudioOutput, DownloadProgress, JarvisSettings } from "../lib/ipc";
import { Icon } from "./Icon";
import PageHeader from "./PageHeader";
import ApiKeysTab from "./settings/ApiKeysTab";
import LanguageTab from "./settings/LanguageTab";
import ModelsTab from "./settings/ModelsTab";
import ServicesTab from "./settings/ServicesTab";
import SoundTab from "./settings/SoundTab";
import SystemTab from "./settings/SystemTab";

type TabId = "models" | "sound" | "keys" | "services" | "language" | "system";

const tabs: { id: TabId; label: string; icon: Parameters<typeof Icon>[0]["name"] }[] = [
  { id: "models", label: "Models", icon: "spark" },
  { id: "sound", label: "Sound & Speech", icon: "volume" },
  { id: "keys", label: "API Keys", icon: "key" },
  { id: "services", label: "Services", icon: "service" },
  { id: "language", label: "Language", icon: "globe" },
  { id: "system", label: "System & PC", icon: "computer" },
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
  const { t } = useI18n();
  const [tab, setTab] = useState<TabId>("models");
  const tabLabels: Record<TabId, string> = {
    models: t("Models", "Модели"),
    sound: t("Sound & Speech", "Звук и речь"),
    keys: t("API Keys", "API-ключи"),
    services: t("Services", "Сервисы"),
    language: t("Language", "Язык"),
    system: t("System & PC", "Система и ПК"),
  };

  return (
    <div className="scrollbar-soft h-full overflow-y-auto px-6 py-6 lg:px-8 lg:py-7">
      <div className="settings-container">
        <PageHeader
          title={t("Settings", "Настройки")}
          description={t(
            "Models, sound, access keys, language, and connected services — all in one place.",
            "Модели, звук, ключи доступа, язык и подключённые сервисы — всё в одном месте.",
          )}
        />

        {notice && <div className="notice-banner mb-5">{notice}</div>}

        <div
          className="settings-tabs"
          role="tablist"
          aria-label={t("Settings sections", "Разделы настроек")}
        >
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
              <span>{tabLabels[item.id]}</span>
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
        {tab === "language" && (
          <LanguageTab settings={settings} onSave={onSave} onNotice={onNotice} />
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
