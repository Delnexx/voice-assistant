import { useEffect, useState } from "react";
import {
  listConnectedServices,
  setServiceEnabled,
  type ConnectedService,
} from "../lib/ipc";
import { Icon } from "./Icon";
import PageHeader from "./PageHeader";

function humanServiceName(name: string): string {
  const key = name.toLowerCase().replace(/[\s_-]+/g, "");
  if (key.includes("spotify")) return "Spotify";
  if (key.includes("filesystem") || key.includes("files")) return "Файлы";
  if (key.includes("github")) return "GitHub";
  if (key.includes("browser") || key.includes("puppeteer") || key.includes("playwright")) {
    return "Браузер";
  }
  if (key.includes("sqlite") || key.includes("database")) return "Заметки";
  if (key.includes("fetch") || key.includes("web")) return "Интернет";
  if (key.includes("server") || key === "mcp") return "Сервис";
  const clean = name
    .replace(/\bmcp\b/gi, "")
    .replace(/[_-]+/g, " ")
    .replace(/\s+/g, " ")
    .trim();
  if (!clean) return "Сервис";
  return clean.charAt(0).toUpperCase() + clean.slice(1);
}

function Keycaps({ hotkey }: { hotkey: string }) {
  const parts = hotkey.split("+").map((part) => part.trim()).filter(Boolean);
  return (
    <span className="flex flex-wrap items-center gap-1.5">
      {parts.map((part, index) => (
        <span key={`${part}-${index}`} className="flex items-center gap-1.5">
          {index > 0 && <span className="text-[10px] text-slate-600">+</span>}
          <kbd className="keycap">{part}</kbd>
        </span>
      ))}
    </span>
  );
}

export default function SettingsView({
  hotkey,
  notice,
  onNotice,
}: {
  hotkey: string;
  notice?: string;
  onNotice: (message: string) => void;
}) {
  const [services, setServices] = useState<ConnectedService[]>([]);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    let active = true;
    listConnectedServices()
      .then((next) => {
        if (active) setServices(next);
      })
      .catch(() => {
        if (active) onNotice("Не удалось загрузить подключённые сервисы.");
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [onNotice]);

  const toggle = async (name: string, enabled: boolean) => {
    setServices((current) =>
      current.map((service) => (service.name === name ? { ...service, enabled } : service)),
    );
    try {
      await setServiceEnabled(name, enabled);
      onNotice("Готово. Изменение применится после перезапуска JARVIS.");
    } catch {
      setServices((current) =>
        current.map((service) =>
          service.name === name ? { ...service, enabled: !enabled } : service,
        ),
      );
      onNotice("Не удалось изменить сервис.");
    }
  };

  return (
    <div className="scrollbar-soft h-full overflow-y-auto px-7 py-6">
      <div className="mx-auto max-w-[860px]">
        <PageHeader
          title="Настройки"
          description="Горячая клавиша, подключённые сервисы и спокойные настройки JARVIS."
        />

        {notice && <div className="notice-banner mb-4">{notice}</div>}

        <div className="grid gap-4 lg:grid-cols-2">
          <section className="glass-card p-5">
            <div className="mb-3 flex items-center gap-2.5">
              <span className="section-icon">
                <Icon name="keyboard" className="h-[17px] w-[17px]" />
              </span>
              <div>
                <h2 className="text-[13px] font-medium text-slate-100">Горячая клавиша</h2>
                <p className="text-[10.5px] text-slate-500">Показать окно или прервать ответ</p>
              </div>
            </div>
            <Keycaps hotkey={hotkey} />
            <p className="mt-3 text-[10.5px] leading-relaxed text-slate-500">
              Нажмите, чтобы открыть JARVIS с любого экрана. Если JARVIS уже говорит, нажатие
              остановит ответ.
            </p>
          </section>

          <section className="glass-card p-5">
            <div className="mb-3 flex items-center gap-2.5">
              <span className="section-icon">
                <Icon name="spark" className="h-[17px] w-[17px]" />
              </span>
              <div>
                <h2 className="text-[13px] font-medium text-slate-100">Предпочтения</h2>
                <p className="text-[10.5px] text-slate-500">Безопасные значения по умолчанию</p>
              </div>
            </div>
            <ul className="space-y-2.5">
              {[
                ["Ответы голосом", "Включены"],
                ["Язык общения", "Русский"],
                ["Островок", "Настраивается в «Звук и речь»"],
                ["Оформление", "Тёмное стекло"],
              ].map(([label, value]) => (
                <li key={label} className="preference-row">
                  <span className="text-[11px] text-slate-400">{label}</span>
                  <span className="text-[11px] text-slate-200">{value}</span>
                </li>
              ))}
            </ul>
          </section>
        </div>

        <section className="glass-card mt-4 p-5">
          <div className="mb-4 flex items-center gap-2.5">
            <span className="section-icon">
              <Icon name="service" className="h-[17px] w-[17px]" />
            </span>
            <div>
              <h2 className="text-[13px] font-medium text-slate-100">Подключённые сервисы</h2>
              <p className="text-[10.5px] text-slate-500">
                Дополнительные возможности, которые можно включать и выключать
              </p>
            </div>
          </div>

          {loading ? (
            <p className="text-[11px] text-slate-500">Загружаю...</p>
          ) : services.length === 0 ? (
            <div className="empty-state">
              <Icon name="service" className="h-6 w-6 text-slate-600" />
              <p>Подключённых сервисов пока нет. JARVIS работает и без них.</p>
            </div>
          ) : (
            <ul className="space-y-2">
              {services.map((service) => (
                <li key={service.name} className="list-row">
                  <span className="list-icon">
                    <Icon name="service" className="h-[15px] w-[15px]" />
                  </span>
                  <span className="min-w-0 flex-1">
                    <span className="block truncate text-[12px] text-slate-200">
                      {humanServiceName(service.name)}
                    </span>
                    <span className="mt-0.5 block text-[10px] text-slate-500">
                      {service.enabled ? "Подключён" : "Отключён"}
                    </span>
                  </span>
                  <button
                    type="button"
                    role="switch"
                    aria-checked={service.enabled}
                    aria-label={`Переключить ${humanServiceName(service.name)}`}
                    className={`service-switch ${service.enabled ? "is-on" : ""}`}
                    onClick={() => void toggle(service.name, !service.enabled)}
                  >
                    <span />
                  </button>
                </li>
              ))}
            </ul>
          )}

          <p className="mt-4 text-[10px] leading-relaxed text-slate-600">
            Изменения вступают в силу после перезапуска JARVIS.
          </p>
        </section>
      </div>
    </div>
  );
}
