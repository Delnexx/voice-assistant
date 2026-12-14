import { useEffect, useState } from "react";
import {
  clearMemories,
  deleteMemory,
  deleteReminder,
  listConnectedServices,
  listMemories,
  listRemindersSafe,
  setServiceEnabled,
  type ConnectedService,
  type JarvisSettings,
  type MemoryItem,
  type ReminderItem,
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

function Toggle({
  checked,
  onChange,
  label,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      className={`service-switch ${checked ? "is-on" : ""}`}
      onClick={() => onChange(!checked)}
    >
      <span />
    </button>
  );
}

export default function ServicesTab({
  settings,
  onSave,
  onNotice,
}: {
  settings: JarvisSettings;
  onSave: (settings: JarvisSettings) => Promise<void>;
  onNotice: (message: string) => void;
}) {
  const [services, setServices] = useState<ConnectedService[]>([]);
  const [loading, setLoading] = useState(true);
  const [memories, setMemories] = useState<MemoryItem[]>([]);
  const [memoryOpen, setMemoryOpen] = useState(false);
  const [memoryLoading, setMemoryLoading] = useState(false);
  const [reminders, setReminders] = useState<ReminderItem[]>([]);
  const [remindersOpen, setRemindersOpen] = useState(false);
  const [remindersLoading, setRemindersLoading] = useState(false);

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

  const saveServices = (partial: Partial<JarvisSettings["services"]>) => {
    void onSave({ ...settings, services: { ...settings.services, ...partial } });
  };

  const toggleMcpService = async (name: string, enabled: boolean) => {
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

  const loadMemories = async () => {
    setMemoryLoading(true);
    try {
      setMemories(await listMemories());
    } catch {
      onNotice("Не удалось загрузить память.");
    } finally {
      setMemoryLoading(false);
    }
  };

  const toggleMemoryPanel = () => {
    const next = !memoryOpen;
    setMemoryOpen(next);
    if (next) void loadMemories();
  };

  const removeMemory = async (id: number) => {
    try {
      await deleteMemory(id);
      setMemories((current) => current.filter((item) => item.id !== id));
    } catch {
      onNotice("Не удалось удалить запись памяти.");
    }
  };

  const wipeMemories = async () => {
    if (!window.confirm("Очистить всю сохранённую память JARVIS?")) return;
    try {
      const removed = await clearMemories();
      setMemories([]);
      onNotice(`Память очищена: удалено записей — ${removed}.`);
    } catch {
      onNotice("Не удалось очистить память.");
    }
  };

  const loadReminders = async () => {
    setRemindersLoading(true);
    setReminders(await listRemindersSafe());
    setRemindersLoading(false);
  };

  const toggleRemindersPanel = () => {
    const next = !remindersOpen;
    setRemindersOpen(next);
    if (next) void loadReminders();
  };

  const removeReminder = async (id: number) => {
    try {
      await deleteReminder(id);
      setReminders((current) => current.filter((item) => item.id !== id));
    } catch {
      onNotice("Не удалось удалить напоминание.");
    }
  };

  return (
    <div className="settings-stack">
      <div className="services-grid">
        <section className="glass-card feature-card">
          <div className="feature-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="image" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">Зрение экрана</h2>
                <p className="card-desc">
                  JARVIS делает скриншот активного окна или всего экрана в нативном
                  разрешении и отвечает на вопросы «Что у меня на экране?», «Помоги с
                  ошибкой в этом окне».
                </p>
              </div>
            </div>
            <Toggle
              checked={settings.services.vision}
              onChange={(vision) => saveServices({ vision })}
              label="Зрение экрана"
            />
          </div>
        </section>

        <section className="glass-card feature-card">
          <div className="feature-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="spark" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">Память ассистента</h2>
                <p className="card-desc">
                  Долгосрочный контекст: город для погоды, имя, любимый браузер и
                  привычки. Факты автоматически попадают в системный промпт.
                </p>
              </div>
            </div>
            <Toggle
              checked={settings.services.memory}
              onChange={(memory) => saveServices({ memory })}
              label="Память ассистента"
            />
          </div>
          <div className="feature-actions">
            <button type="button" className="btn-secondary" onClick={toggleMemoryPanel}>
              <Icon name="history" className="h-4 w-4" />
              {memoryOpen ? "Скрыть память" : "Посмотреть память"}
            </button>
            <button
              type="button"
              className="btn-secondary"
              onClick={() => void wipeMemories()}
            >
              <Icon name="trash" className="h-4 w-4" />
              Очистить память
            </button>
          </div>
          {memoryOpen && (
            <div className="feature-panel scrollbar-soft">
              {memoryLoading && <p className="history-empty">Загрузка...</p>}
              {!memoryLoading && memories.length === 0 && (
                <p className="history-empty">
                  Память пока пуста. Скажите, например: «Запомни, что я живу в Москве».
                </p>
              )}
              {memories.map((item) => (
                <div key={item.id} className="memory-row">
                  <span className="api-key-badge is-app">{item.category}</span>
                  <span className="memory-content">{item.content}</span>
                  <button
                    type="button"
                    className="icon-button"
                    onClick={() => void removeMemory(item.id)}
                    aria-label="Удалить запись памяти"
                    title="Удалить"
                  >
                    <Icon name="trash" className="h-4 w-4" />
                  </button>
                </div>
              ))}
            </div>
          )}
        </section>

        <section className="glass-card feature-card">
          <div className="feature-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="service" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">Поиск в интернете и погода</h2>
                <p className="card-desc">
                  Свежие факты, новости и погода. Локальный движок Wigolo и встроенный
                  DuckDuckGo работают без ключей, Tavily подключается при наличии
                  API-ключа.
                </p>
              </div>
            </div>
            <Toggle
              checked={settings.services.web_search}
              onChange={(web_search) => saveServices({ web_search })}
              label="Поиск в интернете и погода"
            />
          </div>
          <div className="sound-form">
            <label className="field">
              <span className="field-label">Источник поиска</span>
              <select
                className="field-input"
                value={settings.services.search_mode}
                onChange={(event) =>
                  saveServices({
                    search_mode: event.target.value as JarvisSettings["services"]["search_mode"],
                  })
                }
              >
                <option value="auto">Авто: Wigolo → Tavily → DuckDuckGo</option>
                <option value="wigolo">Wigolo — локальный движок без ключей</option>
                <option value="duckduckgo">Встроенный DuckDuckGo (без ключей)</option>
                <option value="tavily">Сначала Tavily</option>
              </select>
            </label>
            <div className="toggle-row">
              <div className="toggle-row-copy">
                <span className="toggle-row-title">Чтение ссылок из буфера обмена</span>
                <span className="field-hint">
                  Разрешает инструменту clipboard читать и записывать текст, когда вы об
                  этом просите.
                </span>
              </div>
              <Toggle
                checked={settings.services.clipboard}
                onChange={(clipboard) => saveServices({ clipboard })}
                label="Чтение буфера обмена"
              />
            </div>
          </div>
        </section>

        <section className="glass-card feature-card">
          <div className="feature-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="volume" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">Таймеры, напоминания и медиа</h2>
                <p className="card-desc">
                  Таймеры и напоминания голосом, управление треками через Windows Media
                  Controls, Spotify и громкостью ПК.
                </p>
              </div>
            </div>
            <Toggle
              checked={settings.services.media}
              onChange={(media) => saveServices({ media })}
              label="Таймеры, напоминания и медиа"
            />
          </div>
          <div className="feature-actions">
            <button type="button" className="btn-secondary" onClick={toggleRemindersPanel}>
              <Icon name="bell" className="h-4 w-4" />
              {remindersOpen ? "Скрыть напоминания" : "Активные напоминания"}
            </button>
          </div>
          {remindersOpen && (
            <div className="feature-panel scrollbar-soft">
              {remindersLoading && <p className="history-empty">Загрузка...</p>}
              {!remindersLoading && reminders.length === 0 && (
                <p className="history-empty">Активных напоминаний и таймеров нет.</p>
              )}
              {reminders.map((item) => (
                <div key={item.id} className="memory-row">
                  <span className="api-key-badge is-env">{item.display}</span>
                  <span className="memory-content">{item.label}</span>
                  <button
                    type="button"
                    className="icon-button"
                    onClick={() => void removeReminder(item.id)}
                    aria-label="Удалить напоминание"
                    title="Удалить"
                  >
                    <Icon name="trash" className="h-4 w-4" />
                  </button>
                </div>
              ))}
            </div>
          )}
        </section>

        <section className="glass-card feature-card services-span">
          <div className="feature-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="keyboard" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">Выполнение команд (Shell / PowerShell)</h2>
                <p className="card-desc">
                  Запуск команд и сборок по голосовой просьбе или из сценариев. Выберите,
                  насколько строго спрашивать подтверждение.
                </p>
              </div>
            </div>
            <Toggle
              checked={settings.services.shell}
              onChange={(shell) => saveServices({ shell })}
              label="Выполнение команд"
            />
          </div>
          <div className="shell-mode-grid">
            {(
              [
                {
                  id: "confirm" as const,
                  title: "Всегда спрашивать подтверждение",
                  hint: "Перед каждой командой появляется окно с текстом команды — можно разрешить или отклонить.",
                },
                {
                  id: "safe" as const,
                  title: "Только безопасные",
                  hint: "Команды запускаются без вопросов, но опасные операции (удаление, реестр, отключение служб) блокируются.",
                },
              ] as const
            ).map((mode) => (
              <button
                key={mode.id}
                type="button"
                className={`choice-card ${
                  settings.services.shell_mode === mode.id ? "is-selected" : ""
                }`}
                onClick={() => saveServices({ shell_mode: mode.id })}
              >
                <span className="choice-dot" />
                <span className="min-w-0 flex-1 text-left">
                  <span className="block text-[13px] text-[#f3f4f6]">{mode.title}</span>
                  <span className="mt-1 block text-[12px] leading-relaxed text-[#9ca3af]">
                    {mode.hint}
                  </span>
                </span>
              </button>
            ))}
          </div>
        </section>
      </div>

      <section className="glass-card">
        <div className="card-head">
          <div className="card-head-title">
            <span className="section-icon">
              <Icon name="service" className="h-[18px] w-[18px]" />
            </span>
            <div>
              <h2 className="card-title">MCP-сервисы</h2>
              <p className="card-desc">
                Дополнительные инструменты из mcp.json — их можно включать и выключать
              </p>
            </div>
          </div>
        </div>

        {loading ? (
          <p className="history-empty">Загрузка...</p>
        ) : services.length === 0 ? (
          <div className="empty-state">
            <Icon name="service" className="h-6 w-6 text-[#9ca3af]" />
            <p>Подключённых MCP-сервисов пока нет. JARVIS работает и без них.</p>
          </div>
        ) : (
          <div className="services-list">
            {services.map((service) => (
              <div key={service.name} className="list-row">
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
                <Toggle
                  checked={service.enabled}
                  onChange={(enabled) => void toggleMcpService(service.name, enabled)}
                  label={`Переключить ${humanServiceName(service.name)}`}
                />
              </div>
            ))}
          </div>
        )}

        <p className="card-footnote">
          Изменения MCP-сервисов вступают в силу после перезапуска JARVIS.
        </p>
      </section>
    </div>
  );
}
