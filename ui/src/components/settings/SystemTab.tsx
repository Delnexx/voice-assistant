import { useEffect, useState } from "react";
import { getPcSummary, rescanPcMap, type PcSummary } from "../../lib/ipc";
import { Icon } from "../Icon";

const emptySummary: PcSummary = {
  apps: [],
  folders: [],
  playlists: [],
  macros: [],
  notes: [],
};

const appNames: Record<string, string> = {
  brave: "Brave",
  chrome: "Google Chrome",
  code: "Visual Studio Code",
  discord: "Discord",
  excel: "Excel",
  explorer: "Проводник",
  msedge: "Microsoft Edge",
  mspaint: "Paint",
  "ms-teams": "Microsoft Teams",
  notepad: "Блокнот",
  outlook: "Outlook",
  photos: "Фотографии",
  powershell: "PowerShell",
  spotify: "Spotify",
  steam: "Steam",
  telegram: "Telegram",
  vscode: "Visual Studio Code",
  word: "Word",
  "7zfm": "7-Zip",
};

function appLabel(name: string): string {
  const key = name.replace(/\.exe$/i, "").trim().toLowerCase();
  return appNames[key] ?? name.replace(/\.exe$/i, "").trim();
}

function Keycaps({ hotkey }: { hotkey: string }) {
  const parts = hotkey.split("+").map((part) => part.trim()).filter(Boolean);
  return (
    <span className="flex flex-wrap items-center gap-1.5">
      {parts.map((part, index) => (
        <span key={`${part}-${index}`} className="flex items-center gap-1.5">
          {index > 0 && <span className="text-[11.5px] text-[#9ca3af]">+</span>}
          <kbd className="keycap">{part}</kbd>
        </span>
      ))}
    </span>
  );
}

export default function SystemTab({
  hotkey,
  onNotice,
}: {
  hotkey: string;
  onNotice: (message: string) => void;
}) {
  const [summary, setSummary] = useState<PcSummary>(emptySummary);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    setLoading(true);
    void getPcSummary()
      .then((next) => {
        if (active) setSummary(next);
      })
      .catch(() => {
        if (active) setError("Не удалось загрузить список программ.");
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, []);

  const refresh = async () => {
    setBusy(true);
    setError("");
    try {
      setSummary(await rescanPcMap());
      onNotice("Список программ и папок обновлён.");
    } catch {
      setError("Не удалось обновить список. Попробуйте ещё раз.");
    } finally {
      setBusy(false);
    }
  };

  const visibleApps = summary.apps.slice(0, 18);

  return (
    <div className="settings-stack">
      <div className="grid gap-4 lg:grid-cols-2">
        <section className="glass-card p-5">
          <div className="mb-3 flex items-center gap-2.5">
            <span className="section-icon">
              <Icon name="keyboard" className="h-[17px] w-[17px]" />
            </span>
            <div>
              <h2 className="text-[15px] font-medium text-[#f3f4f6]">Горячая клавиша</h2>
              <p className="text-[12px] text-[#9ca3af]">Показать окно или прервать ответ</p>
            </div>
          </div>
          <Keycaps hotkey={hotkey} />
          <p className="mt-3 text-[12px] leading-relaxed text-[#9ca3af]">
            Нажмите, чтобы открыть JARVIS с любого экрана. Если JARVIS уже говорит,
            нажатие остановит ответ.
          </p>
        </section>

        <section className="glass-card p-5">
          <div className="mb-3 flex items-center gap-2.5">
            <span className="section-icon">
              <Icon name="spark" className="h-[17px] w-[17px]" />
            </span>
            <div>
              <h2 className="text-[15px] font-medium text-[#f3f4f6]">Внешний вид</h2>
              <p className="text-[12px] text-[#9ca3af]">Спокойная тёмная тема</p>
            </div>
          </div>
          <ul className="space-y-2.5">
            {[
              ["Оформление", "Тёмное стекло"],
              ["Запуск", "Окно открывается сразу"],
              ["Второй запуск", "Показывает уже открытый JARVIS"],
              ["Работа", "Значок остаётся в трее"],
            ].map(([label, value]) => (
              <li key={label} className="preference-row">
                <span className="text-[12.5px] text-[#9ca3af]">{label}</span>
                <span className="text-[12.5px] text-[#f3f4f6]">{value}</span>
              </li>
            ))}
          </ul>
        </section>
      </div>

      <section className="glass-card p-5">
        <div className="mb-4 flex items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <span className="section-icon">
              <Icon name="computer" className="h-[17px] w-[17px]" />
            </span>
            <div>
              <h2 className="text-[15px] font-medium text-[#f3f4f6]">Программы на компьютере</h2>
              <p className="text-[12px] text-[#9ca3af]">
                JARVIS знает установленные программы, чтобы быстрее открывать нужное
              </p>
            </div>
          </div>
          <button
            type="button"
            className="btn-secondary"
            onClick={() => void refresh()}
            disabled={busy}
          >
            <Icon name="refresh" className={`h-4 w-4 ${busy ? "animate-spin" : ""}`} />
            {busy ? "Обновляю..." : "Обновить список"}
          </button>
        </div>

        {error && <div className="notice-banner mb-4">{error}</div>}

        <div className="grid gap-3 sm:grid-cols-3">
          <div className="stat-card">
            <span className="stat-value">{loading ? "—" : summary.apps.length}</span>
            <span className="stat-label">программ</span>
          </div>
          <div className="stat-card">
            <span className="stat-value">{loading ? "—" : summary.folders.length}</span>
            <span className="stat-label">папок</span>
          </div>
          <div className="stat-card">
            <span className="stat-value">{loading ? "—" : summary.macros.length}</span>
            <span className="stat-label">сценариев</span>
          </div>
        </div>

        <div className="mt-4">
          {loading ? (
            <p className="text-[12.5px] text-[#9ca3af]">Загружаю...</p>
          ) : visibleApps.length === 0 ? (
            <p className="text-[12.5px] text-[#9ca3af]">
              Пока ничего не найдено. Нажмите «Обновить список».
            </p>
          ) : (
            <div className="flex flex-wrap gap-1.5">
              {visibleApps.map((app) => (
                <span key={app} className="app-chip">
                  {appLabel(app)}
                </span>
              ))}
              {summary.apps.length > visibleApps.length && (
                <span className="app-chip is-muted">
                  +{summary.apps.length - visibleApps.length} ещё
                </span>
              )}
            </div>
          )}
        </div>
      </section>
    </div>
  );
}
