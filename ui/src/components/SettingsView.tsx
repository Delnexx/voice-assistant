import { useEffect, useState } from "react";
import {
  listApiKeys,
  listConnectedServices,
  setApiKey,
  setServiceEnabled,
  type ApiKeyStatus,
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

function apiKeySourceLabel(source: ApiKeyStatus["source"]): string {
  if (source === "app") return "Сохранён в JARVIS";
  if (source === "env") return "Из .env";
  return "Не задан";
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
  const [apiKeys, setApiKeys] = useState<ApiKeyStatus[]>([]);
  const [apiKeysLoading, setApiKeysLoading] = useState(true);
  const [keyDrafts, setKeyDrafts] = useState<Record<string, string>>({});
  const [savingKey, setSavingKey] = useState<string | null>(null);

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

  useEffect(() => {
    let active = true;
    listApiKeys()
      .then((next) => {
        if (active) setApiKeys(next);
      })
      .catch(() => {
        if (active) onNotice("Не удалось загрузить API-ключи.");
      })
      .finally(() => {
        if (active) setApiKeysLoading(false);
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

  const saveKey = async (key: ApiKeyStatus) => {
    const value = (keyDrafts[key.id] ?? "").trim();
    if (!value) {
      onNotice("Введите API-ключ.");
      return;
    }
    setSavingKey(key.id);
    try {
      await setApiKey(key.id, value);
      setApiKeys(await listApiKeys());
      setKeyDrafts((current) => ({ ...current, [key.id]: "" }));
      onNotice(`${key.label}: ключ сохранён.`);
    } catch {
      onNotice(`Не удалось сохранить ключ ${key.label}.`);
    } finally {
      setSavingKey(null);
    }
  };

  const removeKey = async (key: ApiKeyStatus) => {
    if (!window.confirm(`Удалить сохранённый ключ ${key.label}?`)) return;
    setSavingKey(key.id);
    try {
      await setApiKey(key.id, "");
      setApiKeys(await listApiKeys());
      onNotice(`${key.label}: ключ удалён.`);
    } catch {
      onNotice(`Не удалось удалить ключ ${key.label}.`);
    } finally {
      setSavingKey(null);
    }
  };

  return (
    <div className="scrollbar-soft h-full overflow-y-auto px-7 py-6">
      <div className="mx-auto max-w-[860px]">
        <PageHeader
          title="Настройки"
          description="Горячая клавиша, API-ключи, подключённые сервисы и спокойные настройки JARVIS."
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
              <Icon name="key" className="h-[17px] w-[17px]" />
            </span>
            <div>
              <h2 className="text-[13px] font-medium text-slate-100">API-ключи</h2>
              <p className="text-[10.5px] text-slate-500">
                Ключи поиска хранятся локально и шифруются Windows DPAPI
              </p>
            </div>
          </div>

          {apiKeysLoading ? (
            <p className="text-[11px] text-slate-500">Загрузка...</p>
          ) : apiKeys.length === 0 ? (
            <div className="empty-state">
              <Icon name="key" className="h-6 w-6 text-slate-600" />
              <p>Ключи недоступны. Проверьте, что JARVIS запущен.</p>
            </div>
          ) : (
            <div className="space-y-3">
              {apiKeys.map((key) => {
                const draft = keyDrafts[key.id] ?? "";
                const saving = savingKey === key.id;
                return (
                  <div key={key.id} className="api-key-row">
                    <div className="api-key-head">
                      <span className="list-icon">
                        <Icon name="key" className="h-[15px] w-[15px]" />
                      </span>
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-center gap-2">
                          <span className="text-[12px] text-slate-200">{key.label}</span>
                          <span className={`api-key-badge is-${key.source}`}>
                            {apiKeySourceLabel(key.source)}
                          </span>
                        </div>
                        <p className="mt-0.5 text-[10px] text-slate-500">
                          {key.id === "tavily"
                            ? "Основной поиск: Tavily Search API"
                            : "Резервный SERP: Bright Data"}
                        </p>
                      </div>
                    </div>
                    <div className="api-key-actions">
                      <input
                        type="password"
                        className="api-key-input"
                        value={draft}
                        onChange={(event) =>
                          setKeyDrafts((current) => ({
                            ...current,
                            [key.id]: event.target.value,
                          }))
                        }
                        placeholder={
                          key.configured
                            ? "Ключ задан. Вставьте новый, чтобы заменить"
                            : "Вставьте API-ключ"
                        }
                        autoComplete="off"
                        spellCheck={false}
                        aria-label={`${key.label} API-ключ`}
                      />
                      <button
                        type="button"
                        className="glass-button"
                        disabled={!draft.trim() || saving}
                        onClick={() => void saveKey(key)}
                      >
                        {saving ? "Сохраняю..." : "Сохранить"}
                      </button>
                      {key.source === "app" && (
                        <button
                          type="button"
                          className="api-key-remove"
                          disabled={saving}
                          onClick={() => void removeKey(key)}
                        >
                          Удалить
                        </button>
                      )}
                    </div>
                  </div>
                );
              })}
            </div>
          )}

          <p className="mt-4 text-[10px] leading-relaxed text-slate-600">
            Ключ из настроек имеет приоритет над <code>.env</code>; изменения применяются сразу.
            Файл <code>data/secrets.dat</code> зашифрован DPAPI и доступен только текущему
            пользователю Windows.
          </p>
        </section>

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
