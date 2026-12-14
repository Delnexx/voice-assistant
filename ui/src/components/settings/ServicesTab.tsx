import { useEffect, useState } from "react";
import {
  addMcpService,
  clearMemories,
  deleteMemory,
  deleteReminder,
  listConnectedServices,
  listMemories,
  listRemindersSafe,
  openSource,
  removeMcpService,
  searchMcpCatalog,
  setServiceEnabled,
  type ConnectedService,
  type JarvisSettings,
  type McpCatalogEntry,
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
  const [mcpQuery, setMcpQuery] = useState("");
  const [mcpSearching, setMcpSearching] = useState(false);
  const [mcpResults, setMcpResults] = useState<McpCatalogEntry[]>([]);
  const [mcpSearched, setMcpSearched] = useState(false);
  const [mcpError, setMcpError] = useState("");
  const [mcpFormOpen, setMcpFormOpen] = useState(false);
  const [mcpName, setMcpName] = useState("");
  const [mcpCommand, setMcpCommand] = useState("");
  const [mcpArgs, setMcpArgs] = useState("");
  const [mcpEnv, setMcpEnv] = useState("");
  const [mcpSaving, setMcpSaving] = useState(false);

  const refreshServices = async () => {
    try {
      setServices(await listConnectedServices());
    } catch {
      onNotice("Не удалось загрузить подключённые сервисы.");
    }
  };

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

  const openMcpForm = (entry?: McpCatalogEntry) => {
    setMcpName(entry?.suggestedName ?? "");
    setMcpCommand(entry?.install?.command ?? "");
    setMcpArgs((entry?.install?.args ?? []).join("\n"));
    setMcpEnv(
      Object.entries(entry?.install?.env ?? {})
        .map(([key, value]) => `${key}=${value}`)
        .join("\n"),
    );
    setMcpFormOpen(true);
  };

  const parseMcpEnv = (raw: string): Record<string, string> => {
    const result: Record<string, string> = {};
    for (const line of raw.split(/\r?\n/)) {
      const trimmed = line.trim();
      if (!trimmed || trimmed.startsWith("#")) continue;
      const index = trimmed.indexOf("=");
      if (index <= 0) continue;
      const key = trimmed.slice(0, index).trim();
      const value = trimmed.slice(index + 1).trim();
      if (key) result[key] = value;
    }
    return result;
  };

  const saveMcpService = async () => {
    if (!mcpName.trim() || !mcpCommand.trim()) {
      onNotice("Заполните имя и команду запуска MCP-сервера.");
      return;
    }
    setMcpSaving(true);
    try {
      await addMcpService({
        name: mcpName.trim(),
        command: mcpCommand.trim(),
        args: mcpArgs
          .split(/\r?\n/)
          .map((line) => line.trim())
          .filter(Boolean),
        env: parseMcpEnv(mcpEnv),
      });
      await refreshServices();
      setMcpFormOpen(false);
      onNotice("MCP-сервер добавлен. Перезапустите JARVIS, чтобы подключить его.");
    } catch (error) {
      onNotice(
        typeof error === "string" && error.trim()
          ? error
          : "Не удалось сохранить MCP-сервер.",
      );
    } finally {
      setMcpSaving(false);
    }
  };

  const deleteMcpService = async (name: string) => {
    if (!window.confirm(`Удалить MCP-сервер «${name}» из mcp.json?`)) return;
    try {
      await removeMcpService(name);
      await refreshServices();
      onNotice("MCP-сервер удалён. Перезапустите JARVIS, чтобы применить изменения.");
    } catch {
      onNotice("Не удалось удалить MCP-сервер.");
    }
  };

  const runMcpSearch = async () => {
    const query = mcpQuery.trim();
    if (!query) return;
    setMcpSearching(true);
    setMcpError("");
    try {
      const results = await searchMcpCatalog(query);
      setMcpResults(results);
      setMcpSearched(true);
    } catch (error) {
      setMcpResults([]);
      setMcpSearched(true);
      setMcpError(
        typeof error === "string" && error.trim()
          ? error
          : "Не удалось выполнить поиск MCP-серверов.",
      );
    } finally {
      setMcpSearching(false);
    }
  };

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
                Локальные серверы из mcp.json и поиск плагинов по каталогу MCP / GitHub
              </p>
            </div>
          </div>
          <div className="feature-actions mcp-head-actions">
            <button
              type="button"
              className="btn-secondary"
              onClick={() => openMcpForm()}
            >
              <Icon name="plus" className="h-4 w-4" />
              Добавить локально
            </button>
          </div>
        </div>

        {mcpFormOpen && (
          <div className="mcp-form-panel">
            <div className="mcp-form-grid">
              <label className="field">
                <span className="field-label">Имя сервера</span>
                <input
                  className="field-input"
                  value={mcpName}
                  onChange={(event) => setMcpName(event.target.value)}
                  placeholder="github"
                  spellCheck={false}
                />
              </label>
              <label className="field">
                <span className="field-label">Команда запуска</span>
                <input
                  className="field-input"
                  value={mcpCommand}
                  onChange={(event) => setMcpCommand(event.target.value)}
                  placeholder="npx / uvx / node / docker"
                  spellCheck={false}
                />
              </label>
            </div>
            <label className="field">
              <span className="field-label">Аргументы (по одному на строку)</span>
              <textarea
                className="field-input field-textarea mcp-textarea"
                value={mcpArgs}
                onChange={(event) => setMcpArgs(event.target.value)}
                placeholder={"-y\n@modelcontextprotocol/server-filesystem\nC:/Users/YourName/Documents"}
                spellCheck={false}
              />
            </label>
            <label className="field">
              <span className="field-label">
                Переменные окружения (KEY=VALUE, по одной на строку)
              </span>
              <textarea
                className="field-input field-textarea mcp-textarea"
                value={mcpEnv}
                onChange={(event) => setMcpEnv(event.target.value)}
                placeholder="GITHUB_PERSONAL_ACCESS_TOKEN="
                spellCheck={false}
              />
            </label>
            <div className="feature-actions">
              <button
                type="button"
                className="btn-primary"
                disabled={mcpSaving}
                onClick={() => void saveMcpService()}
              >
                <Icon name="check" className="h-4 w-4" />
                {mcpSaving ? "Сохраняю..." : "Сохранить MCP-сервер"}
              </button>
              <button
                type="button"
                className="btn-secondary"
                onClick={() => setMcpFormOpen(false)}
              >
                Отмена
              </button>
            </div>
          </div>
        )}

        <form
          className="mcp-search-bar"
          onSubmit={(event) => {
            event.preventDefault();
            void runMcpSearch();
          }}
        >
          <input
            className="field-input"
            value={mcpQuery}
            onChange={(event) => setMcpQuery(event.target.value)}
            placeholder="Найти MCP-сервер: GitHub, браузер, база данных, поиск..."
            aria-label="Поиск MCP-серверов"
          />
          <button
            type="submit"
            className="btn-secondary"
            disabled={mcpSearching || !mcpQuery.trim()}
          >
            <Icon name="spark" className="h-4 w-4" />
            {mcpSearching ? "Ищу..." : "Найти"}
          </button>
        </form>
        {mcpError && <p className="mcp-error">{mcpError}</p>}
        {mcpResults.length > 0 && (
          <div className="mcp-catalog-list">
            {mcpResults.map((entry) => (
              <div key={entry.id} className="mcp-catalog-card">
                <div className="mcp-catalog-head">
                  <div className="mcp-catalog-copy">
                    <span className="mcp-catalog-name">{entry.name}</span>
                    <span className="mcp-catalog-meta">
                      {entry.category} · ★ {entry.stars >= 1000 ? `${(entry.stars / 1000).toFixed(1)}k` : entry.stars} · {entry.repo}
                    </span>
                  </div>
                  <div className="mcp-catalog-actions">
                    <button
                      type="button"
                      className="btn-secondary"
                      onClick={() => void openSource(entry.url).catch(() => {})}
                    >
                      Репозиторий
                    </button>
                    <button
                      type="button"
                      className="btn-primary"
                      onClick={() => openMcpForm(entry)}
                    >
                      Добавить
                    </button>
                  </div>
                </div>
                {entry.description && (
                  <p className="mcp-catalog-desc">{entry.description}</p>
                )}
                <div className="mcp-catalog-tags">
                  {entry.install ? (
                    <span className="api-key-badge is-app">{entry.install.command}</span>
                  ) : (
                    <span className="api-key-badge is-env">настроить вручную</span>
                  )}
                  {entry.installNote && (
                    <span className="mcp-catalog-note">{entry.installNote}</span>
                  )}
                  <button
                    type="button"
                    className="mcp-link-button"
                    onClick={() => void openSource(entry.catalogUrl).catch(() => {})}
                  >
                    mcpservers.org
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
        {mcpSearched && !mcpSearching && mcpResults.length === 0 && !mcpError && (
          <p className="history-empty">
            Ничего не найдено. Попробуйте другое название или добавьте сервер локально.
          </p>
        )}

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
              <div key={service.name} className="list-row mcp-service-row">
                <span className="list-icon">
                  <Icon name="service" className="h-[15px] w-[15px]" />
                </span>
                <span className="min-w-0 flex-1">
                  <span className="block truncate text-[13.5px] text-[#f3f4f6]">
                    {humanServiceName(service.name)}
                  </span>
                  <span className="mt-0.5 block text-[12px] text-[#9ca3af]">
                    {service.enabled ? "Подключён" : "Отключён"}
                    {service.command ? ` · ${service.command}` : ""}
                  </span>
                  {service.args && service.args.length > 0 && (
                    <span className="mcp-service-args" title={service.args.join(" ")}>
                      {service.args.join(" ")}
                    </span>
                  )}
                </span>
                <button
                  type="button"
                  className="icon-button"
                  onClick={() => void deleteMcpService(service.name)}
                  aria-label={`Удалить ${humanServiceName(service.name)}`}
                  title="Удалить из mcp.json"
                >
                  <Icon name="trash" className="h-4 w-4" />
                </button>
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
          Изменения MCP-сервисов вступают в силу после перезапуска JARVIS. Поиск
          использует GitHub API и каталог mcpservers.org; для установки заполните
          команду и переменные окружения.
        </p>
      </section>
    </div>
  );
}
