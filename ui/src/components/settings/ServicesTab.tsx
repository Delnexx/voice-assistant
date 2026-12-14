import { useEffect, useState } from "react";
import {
  listConnectedServices,
  setServiceEnabled,
  type ConnectedService,
} from "../../lib/ipc";
import { Icon } from "../Icon";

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

export default function ServicesTab({
  onNotice,
}: {
  onNotice: (message: string) => void;
}) {
  const [services, setServices] = useState<ConnectedService[]>([]);
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    let active = true;
    void listConnectedServices()
      .then((next) => {
        if (active) setServices(next);
      })
      .catch(() => onNotice("Не удалось загрузить подключённые сервисы."))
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
    <section className="glass-card p-5">
      <div className="mb-4 flex items-center gap-2.5">
        <span className="section-icon">
          <Icon name="service" className="h-[17px] w-[17px]" />
        </span>
        <div>
          <h2 className="text-[15px] font-medium text-[#f3f4f6]">Подключённые сервисы</h2>
          <p className="text-[12px] text-[#9ca3af]">
            Дополнительные возможности, которые можно включать и выключать
          </p>
        </div>
      </div>

      {loading ? (
        <p className="text-[12.5px] text-[#9ca3af]">Загружаю...</p>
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
                <span className="block truncate text-[13.5px] text-[#f3f4f6]">
                  {humanServiceName(service.name)}
                </span>
                <span className="mt-0.5 block text-[12px] text-[#9ca3af]">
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

      <p className="mt-4 text-[12px] leading-relaxed text-[#9ca3af]">
        Изменения вступают в силу после перезапуска JARVIS.
      </p>
    </section>
  );
}
