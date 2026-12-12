import { useEffect, useState } from "react";
import { getPcSummary, rescanPcMap, type PcSummary } from "../lib/ipc";
import { Icon } from "./Icon";
import PageHeader from "./PageHeader";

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

export default function ComputerView({ onNotice }: { onNotice: (message: string) => void }) {
  const [summary, setSummary] = useState<PcSummary>(emptySummary);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    setLoading(true);
    getPcSummary()
      .then((next) => {
        if (active) setSummary(next);
      })
      .catch(() => {
        if (active) setError("Не удалось загрузить список.");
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
      const next = await rescanPcMap();
      setSummary(next);
      onNotice("Список программ и папок обновлён.");
    } catch {
      setError("Не удалось обновить список. Попробуйте ещё раз.");
    } finally {
      setBusy(false);
    }
  };

  const visibleApps = summary.apps.slice(0, 24);

  return (
    <div className="scrollbar-soft h-full overflow-y-auto px-7 py-6">
      <div className="mx-auto max-w-[940px]">
        <PageHeader
          title="Компьютер"
          description="JARVIS знает установленные программы и ваши папки, чтобы быстрее открывать нужное."
          action={
            <button
              type="button"
              className="glass-button"
              onClick={() => void refresh()}
              disabled={busy}
            >
              <Icon
                name="refresh"
                className={`h-4 w-4 ${busy ? "animate-spin" : ""}`}
              />
              {busy ? "Обновляю..." : "Обновить список программ"}
            </button>
          }
        />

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

        <div className="mt-4 grid gap-4 lg:grid-cols-[1.25fr_0.75fr]">
          <section className="glass-card p-5">
            <div className="mb-3 flex items-center gap-2.5">
              <span className="section-icon">
                <Icon name="computer" className="h-[17px] w-[17px]" />
              </span>
              <div>
                <h2 className="text-[13px] font-medium text-slate-100">Программы</h2>
                <p className="text-[10.5px] text-slate-500">Можно просить открыть по имени</p>
              </div>
            </div>
            {loading ? (
              <p className="text-[11px] text-slate-500">Загружаю...</p>
            ) : visibleApps.length === 0 ? (
              <p className="text-[11px] text-slate-500">
                Пока ничего не найдено. Нажмите «Обновить список программ».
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
          </section>

          <section className="glass-card p-5">
            <div className="mb-3 flex items-center gap-2.5">
              <span className="section-icon">
                <Icon name="spark" className="h-[17px] w-[17px]" />
              </span>
              <div>
                <h2 className="text-[13px] font-medium text-slate-100">Папки</h2>
                <p className="text-[10.5px] text-slate-500">Быстрый доступ к вашим местам</p>
              </div>
            </div>
            {loading ? (
              <p className="text-[11px] text-slate-500">Загружаю...</p>
            ) : summary.folders.length === 0 ? (
              <p className="text-[11px] text-slate-500">Папки пока не добавлены.</p>
            ) : (
              <ul className="space-y-1.5">
                {summary.folders.slice(0, 8).map((folder) => (
                  <li key={`${folder.name}-${folder.path}`} className="folder-row">
                    <span className="folder-dot" />
                    <span className="truncate text-[11px] text-slate-300">{folder.name}</span>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </div>

        {summary.notes.length > 0 && (
          <section className="glass-card mt-4 p-5">
            <h2 className="text-[12px] font-medium text-slate-200">Заметки о компьютере</h2>
            <ul className="mt-3 space-y-2">
              {summary.notes.slice(0, 6).map((note, index) => (
                <li key={`${note}-${index}`} className="flex items-start gap-2 text-[11px] text-slate-400">
                  <span className="mt-1.5 h-1 w-1 shrink-0 rounded-full bg-cyan-200/60" />
                  <span>{note}</span>
                </li>
              ))}
            </ul>
          </section>
        )}
      </div>
    </div>
  );
}
