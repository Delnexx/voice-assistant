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
import { useI18n, type Translate } from "../../lib/i18n";

function humanServiceName(name: string, t: Translate): string {
  const key = name.toLowerCase().replace(/[\s_-]+/g, "");
  if (key.includes("spotify")) return "Spotify";
  if (key.includes("filesystem") || key.includes("files")) return t("Files", "Файлы");
  if (key.includes("github")) return "GitHub";
  if (key.includes("browser") || key.includes("puppeteer") || key.includes("playwright")) {
    return t("Browser", "Браузер");
  }
  if (key.includes("sqlite") || key.includes("database")) return t("Notes", "Заметки");
  if (key.includes("fetch") || key.includes("web")) return t("Web", "Интернет");
  if (key.includes("server") || key === "mcp") return t("Service", "Сервис");
  const clean = name
    .replace(/\bmcp\b/gi, "")
    .replace(/[_-]+/g, " ")
    .replace(/\s+/g, " ")
    .trim();
  if (!clean) return t("Service", "Сервис");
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
  const { t } = useI18n();
  const [services, setServices] = useState<ConnectedService[]>([]);
  const [loading, setLoading] = useState(true);
  const [memories, setMemories] = useState<MemoryItem[]>([]);
  const [memoryOpen, setMemoryOpen] = useState(false);
  const [memoryLoading, setMemoryLoading] = useState(false);
  const [reminders, setReminders] = useState<ReminderItem[]>([]);
  const [remindersOpen, setRemindersOpen] = useState(false);
  const [remindersLoading, setRemindersLoading] = useState(false);
  const [mcpQuery, setMcpQuery] = useState("");
  const [mcpModalOpen, setMcpModalOpen] = useState(false);
  const [mcpSearching, setMcpSearching] = useState(false);
  const [mcpResults, setMcpResults] = useState<McpCatalogEntry[]>([]);
  const [mcpSearched, setMcpSearched] = useState(false);
  const [mcpError, setMcpError] = useState("");
  const [mcpFormOpen, setMcpFormOpen] = useState(false);
  const [mcpFormEntryId, setMcpFormEntryId] = useState<string | null>(null);
  const [mcpAddingId, setMcpAddingId] = useState<string | null>(null);
  const [mcpAddedIds, setMcpAddedIds] = useState<Set<string>>(() => new Set());
  const [mcpName, setMcpName] = useState("");
  const [mcpCommand, setMcpCommand] = useState("");
  const [mcpArgs, setMcpArgs] = useState("");
  const [mcpEnv, setMcpEnv] = useState("");
  const [mcpSaving, setMcpSaving] = useState(false);

  const refreshServices = async () => {
    try {
      setServices(await listConnectedServices());
    } catch {
      onNotice(t("Failed to load connected services.", "Не удалось загрузить подключённые сервисы."));
    }
  };

  useEffect(() => {
    let active = true;
    void listConnectedServices()
      .then((next) => {
        if (active) setServices(next);
      })
      .catch(() => onNotice(t("Failed to load connected services.", "Не удалось загрузить подключённые сервисы.")))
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
    setMcpFormEntryId(entry?.id ?? null);
    setMcpFormOpen(true);
  };

  const cancelMcpForm = () => {
    setMcpFormOpen(false);
    setMcpFormEntryId(null);
  };

  const closeMcpModal = () => {
    setMcpModalOpen(false);
    setMcpFormOpen(false);
    setMcpFormEntryId(null);
  };

  useEffect(() => {
    if (!mcpModalOpen) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      if (mcpFormOpen) {
        cancelMcpForm();
      } else {
        setMcpModalOpen(false);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [mcpModalOpen, mcpFormOpen]);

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
      onNotice(t("Enter the MCP server name and launch command.", "Заполните имя и команду запуска MCP-сервера."));
      return;
    }
    const formEntryId = mcpFormEntryId;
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
      if (formEntryId) {
        setMcpAddedIds((current) => new Set(current).add(formEntryId));
      }
      setMcpFormOpen(false);
      setMcpFormEntryId(null);
      onNotice(
        t(
          "MCP server added. Restart JARVIS to connect it.",
          "MCP-сервер добавлен. Перезапустите JARVIS, чтобы подключить его.",
        ),
      );
    } catch (error) {
      onNotice(
        typeof error === "string" && error.trim()
          ? error
          : t("Failed to save the MCP server.", "Не удалось сохранить MCP-сервер."),
      );
    } finally {
      setMcpSaving(false);
    }
  };

  const addCatalogEntry = async (entry: McpCatalogEntry) => {
    const envKeys = entry.install ? Object.keys(entry.install.env ?? {}) : [];
    if (!entry.install || envKeys.length > 0) {
      openMcpForm(entry);
      return;
    }
    if (mcpAddingId) return;
    setMcpAddingId(entry.id);
    try {
      await addMcpService({
        name: entry.suggestedName,
        command: entry.install.command,
        args: entry.install.args ?? [],
        env: {},
      });
      await refreshServices();
      setMcpAddedIds((current) => new Set(current).add(entry.id));
      onNotice(
        t(
          "MCP server added. Restart JARVIS to connect it.",
          "MCP-сервер добавлен. Перезапустите JARVIS, чтобы подключить его.",
        ),
      );
    } catch (error) {
      onNotice(
        typeof error === "string" && error.trim()
          ? error
          : t("Failed to save the MCP server.", "Не удалось сохранить MCP-сервер."),
      );
    } finally {
      setMcpAddingId(null);
    }
  };

  const deleteMcpService = async (name: string) => {
    if (
      !window.confirm(
        t(
          "Delete MCP server \"{name}\" from mcp.json?",
          "Удалить MCP-сервер «{name}» из mcp.json?",
          { name },
        ),
      )
    )
      return;
    try {
      await removeMcpService(name);
      await refreshServices();
      onNotice(
        t(
          "MCP server removed. Restart JARVIS to apply the changes.",
          "MCP-сервер удалён. Перезапустите JARVIS, чтобы применить изменения.",
        ),
      );
    } catch {
      onNotice(t("Failed to delete the MCP server.", "Не удалось удалить MCP-сервер."));
    }
  };

  const runMcpSearch = async () => {
    const query = mcpQuery.trim();
    if (!query) return;
    setMcpModalOpen(true);
    setMcpFormOpen(false);
    setMcpFormEntryId(null);
    setMcpResults([]);
    setMcpSearched(false);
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
          : t("Failed to search MCP servers.", "Не удалось выполнить поиск MCP-серверов."),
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
      onNotice(
        t(
          "Done. The change will take effect after restarting JARVIS.",
          "Готово. Изменение применится после перезапуска JARVIS.",
        ),
      );
    } catch {
      setServices((current) =>
        current.map((service) =>
          service.name === name ? { ...service, enabled: !enabled } : service,
        ),
      );
      onNotice(t("Failed to update the service.", "Не удалось изменить сервис."));
    }
  };

  const loadMemories = async () => {
    setMemoryLoading(true);
    try {
      setMemories(await listMemories());
    } catch {
      onNotice(t("Failed to load memory.", "Не удалось загрузить память."));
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
      onNotice(t("Failed to delete the memory entry.", "Не удалось удалить запись памяти."));
    }
  };

  const wipeMemories = async () => {
    if (!window.confirm(t("Clear all saved JARVIS memory?", "Очистить всю сохранённую память JARVIS?")))
      return;
    try {
      const removed = await clearMemories();
      setMemories([]);
      onNotice(
        t(
          "Memory cleared: {count} entries removed.",
          "Память очищена: удалено записей — {count}.",
          { count: removed },
        ),
      );
    } catch {
      onNotice(t("Failed to clear memory.", "Не удалось очистить память."));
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
      onNotice(t("Failed to delete the reminder.", "Не удалось удалить напоминание."));
    }
  };

  const mcpFormPanel = mcpFormOpen ? (
    <div className="mcp-form-panel">
      <div className="mcp-form-grid">
        <label className="field">
          <span className="field-label">{t("Server name", "Имя сервера")}</span>
          <input
            className="field-input"
            value={mcpName}
            onChange={(event) => setMcpName(event.target.value)}
            placeholder="github"
            spellCheck={false}
          />
        </label>
        <label className="field">
          <span className="field-label">{t("Launch command", "Команда запуска")}</span>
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
        <span className="field-label">{t("Arguments (one per line)", "Аргументы (по одному на строку)")}</span>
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
          {t(
            "Environment variables (KEY=VALUE, one per line)",
            "Переменные окружения (KEY=VALUE, по одной на строку)",
          )}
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
          {mcpSaving ? t("Saving...", "Сохраняю...") : t("Save MCP server", "Сохранить MCP-сервер")}
        </button>
        <button
          type="button"
          className="btn-secondary"
          onClick={cancelMcpForm}
        >
          {t("Cancel", "Отмена")}
        </button>
      </div>
    </div>
  ) : null;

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
                <h2 className="card-title">{t("Screen vision", "Зрение экрана")}</h2>
                <p className="card-desc">
                  {t(
                    "JARVIS takes a screenshot of the active window or the entire screen at native resolution and answers questions like \"What's on my screen?\" or \"Help me fix the error in this window.\"",
                    "JARVIS делает скриншот активного окна или всего экрана в нативном разрешении и отвечает на вопросы «Что у меня на экране?», «Помоги с ошибкой в этом окне».",
                  )}
                </p>
              </div>
            </div>
            <Toggle
              checked={settings.services.vision}
              onChange={(vision) => saveServices({ vision })}
              label={t("Screen vision", "Зрение экрана")}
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
                <h2 className="card-title">{t("Assistant memory", "Память ассистента")}</h2>
                <p className="card-desc">
                  {t(
                    "Long-term context: city for weather, name, favorite browser, and habits. Facts are added to the system prompt automatically.",
                    "Долгосрочный контекст: город для погоды, имя, любимый браузер и привычки. Факты автоматически попадают в системный промпт.",
                  )}
                </p>
              </div>
            </div>
            <Toggle
              checked={settings.services.memory}
              onChange={(memory) => saveServices({ memory })}
              label={t("Assistant memory", "Память ассистента")}
            />
          </div>
          <div className="feature-actions">
            <button type="button" className="btn-secondary" onClick={toggleMemoryPanel}>
              <Icon name="history" className="h-4 w-4" />
              {memoryOpen ? t("Hide memory", "Скрыть память") : t("View memory", "Посмотреть память")}
            </button>
            <button
              type="button"
              className="btn-secondary"
              onClick={() => void wipeMemories()}
            >
              <Icon name="trash" className="h-4 w-4" />
              {t("Clear memory", "Очистить память")}
            </button>
          </div>
          {memoryOpen && (
            <div className="feature-panel scrollbar-soft">
              {memoryLoading && <p className="history-empty">{t("Loading...", "Загрузка...")}</p>}
              {!memoryLoading && memories.length === 0 && (
                <p className="history-empty">
                  {t(
                    "Memory is empty. Try saying, for example: \"Remember that I live in Moscow.\"",
                    "Память пока пуста. Скажите, например: «Запомни, что я живу в Москве».",
                  )}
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
                    aria-label={t("Delete memory entry", "Удалить запись памяти")}
                    title={t("Delete", "Удалить")}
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
                <h2 className="card-title">{t("Web search and weather", "Поиск в интернете и погода")}</h2>
                <p className="card-desc">
                  {t(
                    "Fresh facts, news, and weather. The local Wigolo engine and built-in DuckDuckGo work without keys; Tavily is used when an API key is available.",
                    "Свежие факты, новости и погода. Локальный движок Wigolo и встроенный DuckDuckGo работают без ключей, Tavily подключается при наличии API-ключа.",
                  )}
                </p>
              </div>
            </div>
            <Toggle
              checked={settings.services.web_search}
              onChange={(web_search) => saveServices({ web_search })}
              label={t("Web search and weather", "Поиск в интернете и погода")}
            />
          </div>
          <div className="sound-form">
            <label className="field">
              <span className="field-label">{t("Search source", "Источник поиска")}</span>
              <select
                className="field-input"
                value={settings.services.search_mode}
                onChange={(event) =>
                  saveServices({
                    search_mode: event.target.value as JarvisSettings["services"]["search_mode"],
                  })
                }
              >
                <option value="auto">{t("Auto: Wigolo → Tavily → DuckDuckGo", "Авто: Wigolo → Tavily → DuckDuckGo")}</option>
                <option value="wigolo">{t("Wigolo — local engine, no keys required", "Wigolo — локальный движок без ключей")}</option>
                <option value="duckduckgo">{t("Built-in DuckDuckGo (no keys required)", "Встроенный DuckDuckGo (без ключей)")}</option>
                <option value="tavily">{t("Tavily first", "Сначала Tavily")}</option>
              </select>
            </label>
            <div className="toggle-row">
              <div className="toggle-row-copy">
                <span className="toggle-row-title">{t("Read links from clipboard", "Чтение ссылок из буфера обмена")}</span>
                <span className="field-hint">
                  {t(
                    "Allows the clipboard tool to read and write text when you ask it to.",
                    "Разрешает инструменту clipboard читать и записывать текст, когда вы об этом просите.",
                  )}
                </span>
              </div>
              <Toggle
                checked={settings.services.clipboard}
                onChange={(clipboard) => saveServices({ clipboard })}
                label={t("Clipboard access", "Чтение буфера обмена")}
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
                <h2 className="card-title">{t("Timers, reminders, and media", "Таймеры, напоминания и медиа")}</h2>
                <p className="card-desc">
                  {t(
                    "Voice-controlled timers and reminders, track control via Windows Media Controls and Spotify, and PC volume.",
                    "Таймеры и напоминания голосом, управление треками через Windows Media Controls, Spotify и громкостью ПК.",
                  )}
                </p>
              </div>
            </div>
            <Toggle
              checked={settings.services.media}
              onChange={(media) => saveServices({ media })}
              label={t("Timers, reminders, and media", "Таймеры, напоминания и медиа")}
            />
          </div>
          <div className="feature-actions">
            <button type="button" className="btn-secondary" onClick={toggleRemindersPanel}>
              <Icon name="bell" className="h-4 w-4" />
              {remindersOpen ? t("Hide reminders", "Скрыть напоминания") : t("Active reminders", "Активные напоминания")}
            </button>
          </div>
          {remindersOpen && (
            <div className="feature-panel scrollbar-soft">
              {remindersLoading && <p className="history-empty">{t("Loading...", "Загрузка...")}</p>}
              {!remindersLoading && reminders.length === 0 && (
                <p className="history-empty">{t("No active reminders or timers.", "Активных напоминаний и таймеров нет.")}</p>
              )}
              {reminders.map((item) => (
                <div key={item.id} className="memory-row">
                  <span className="api-key-badge is-env">{item.display}</span>
                  <span className="memory-content">{item.label}</span>
                  <button
                    type="button"
                    className="icon-button"
                    onClick={() => void removeReminder(item.id)}
                    aria-label={t("Delete reminder", "Удалить напоминание")}
                    title={t("Delete", "Удалить")}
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
                <h2 className="card-title">{t("Command execution (Shell / PowerShell)", "Выполнение команд (Shell / PowerShell)")}</h2>
                <p className="card-desc">
                  {t(
                    "Run commands and builds by voice request or from scenarios. Choose how strictly to require confirmation.",
                    "Запуск команд и сборок по голосовой просьбе или из сценариев. Выберите, насколько строго спрашивать подтверждение.",
                  )}
                </p>
              </div>
            </div>
            <Toggle
              checked={settings.services.shell}
              onChange={(shell) => saveServices({ shell })}
              label={t("Command execution", "Выполнение команд")}
            />
          </div>
          <div className="shell-mode-grid">
            {(
              [
                {
                  id: "confirm" as const,
                  title: t("Always ask for confirmation", "Всегда спрашивать подтверждение"),
                  hint: t(
                    "A dialog with the command text appears before each command, so you can allow or decline it.",
                    "Перед каждой командой появляется окно с текстом команды — можно разрешить или отклонить.",
                  ),
                },
                {
                  id: "safe" as const,
                  title: t("Safe commands only", "Только безопасные"),
                  hint: t(
                    "Commands run without prompting, but dangerous operations (deletion, registry edits, disabling services) are blocked.",
                    "Команды запускаются без вопросов, но опасные операции (удаление, реестр, отключение служб) блокируются.",
                  ),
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
              <h2 className="card-title">{t("MCP services", "MCP-сервисы")}</h2>
              <p className="card-desc">
                {t(
                  "Local servers from mcp.json and plugin search across the MCP / GitHub catalog",
                  "Локальные серверы из mcp.json и поиск плагинов по каталогу MCP / GitHub",
                )}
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
              {t("Add locally", "Добавить локально")}
            </button>
          </div>
        </div>

        {!mcpModalOpen && mcpFormPanel}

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
            placeholder={t(
              "Find an MCP server: GitHub, browser, database, search...",
              "Найти MCP-сервер: GitHub, браузер, база данных, поиск...",
            )}
            aria-label={t("Search MCP servers", "Поиск MCP-серверов")}
          />
          <button
            type="submit"
            className="btn-secondary"
            disabled={mcpSearching || !mcpQuery.trim()}
          >
            <Icon name="spark" className="h-4 w-4" />
            {mcpSearching ? t("Searching...", "Ищу...") : t("Search", "Найти")}
          </button>
        </form>

        <div className="mcp-connected-section">
          <div className="mcp-connected-head">
            <span className="field-label">{t("Connected MCP services", "Подключённые MCP-сервисы")}</span>
            {!loading && (
              <span className="mcp-connected-count">{services.length}</span>
            )}
          </div>
          {loading ? (
            <p className="history-empty">{t("Loading...", "Загрузка...")}</p>
          ) : services.length === 0 ? (
            <div className="empty-state">
              <Icon name="service" className="h-6 w-6 text-[#9ca3af]" />
              <p>{t("No MCP services connected yet. JARVIS works without them.", "Подключённых MCP-сервисов пока нет. JARVIS работает и без них.")}</p>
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
                      {humanServiceName(service.name, t)}
                    </span>
                    <span className="mt-0.5 block text-[12px] text-[#9ca3af]">
                      {service.enabled ? t("Connected", "Подключён") : t("Disabled", "Отключён")}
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
                    aria-label={t("Delete {name}", "Удалить {name}", {
                      name: humanServiceName(service.name, t),
                    })}
                    title={t("Remove from mcp.json", "Удалить из mcp.json")}
                  >
                    <Icon name="trash" className="h-4 w-4" />
                  </button>
                  <Toggle
                    checked={service.enabled}
                    onChange={(enabled) => void toggleMcpService(service.name, enabled)}
                    label={t("Toggle {name}", "Переключить {name}", {
                      name: humanServiceName(service.name, t),
                    })}
                  />
                </div>
              ))}
            </div>
          )}
        </div>

        <p className="card-footnote">
          {t(
            "MCP service changes take effect after JARVIS restarts. Search uses the GitHub API and the mcpservers.org catalog; to install, fill in the command and environment variables.",
            "Изменения MCP-сервисов вступают в силу после перезапуска JARVIS. Поиск использует GitHub API и каталог mcpservers.org; для установки заполните команду и переменные окружения.",
          )}
        </p>
      </section>

      {mcpModalOpen && (
        <div
          className="mcp-modal-overlay"
          role="dialog"
          aria-modal="true"
          aria-label={t("Found MCP services", "Найденные MCP-сервисы")}
        >
          <button
            type="button"
            className="mcp-modal-backdrop"
            aria-label={t("Close MCP search window", "Закрыть окно поиска MCP")}
            onClick={closeMcpModal}
          />
          <div className="mcp-modal-panel glass-card">
            <div className="mcp-modal-head">
              <div>
                <h2 className="card-title">{t("Found MCP services", "Найденные MCP-сервисы")}</h2>
                <p className="card-desc">
                  {mcpFormOpen
                    ? t("Configure MCP server", "Настройка добавления MCP-сервера")
                    : mcpSearching
                      ? t('Searching for "{query}"…', "Ищу по запросу «{query}»…", {
                          query: mcpQuery.trim(),
                        })
                      : mcpError
                        ? t('Results for "{query}"', "По запросу «{query}»", {
                            query: mcpQuery.trim(),
                          })
                        : t(
                            'Results for "{query}" · found: {count}',
                            "По запросу «{query}» · найдено: {count}",
                            { query: mcpQuery.trim(), count: mcpResults.length },
                          )}
                </p>
              </div>
              <button
                type="button"
                className="icon-button"
                onClick={closeMcpModal}
                aria-label={t("Close search results", "Закрыть результаты поиска")}
                title={t("Close", "Закрыть")}
              >
                <Icon name="close" className="h-4 w-4" />
              </button>
            </div>

            <div className="mcp-modal-body scrollbar-soft">
              {mcpFormOpen && mcpFormPanel ? (
                <>
                  <button
                    type="button"
                    className="mcp-back-button"
                    onClick={cancelMcpForm}
                  >
                    <Icon name="chevronLeft" className="h-4 w-4" />
                    {t("Back to found MCP", "Назад к найденным MCP")}
                  </button>
                  {mcpFormPanel}
                </>
              ) : mcpSearching ? (
                <div className="mcp-modal-state">
                  <span className="search-spinner" />
                  <span>{t("Searching for MCP servers on GitHub and mcpservers.org…", "Ищу MCP-серверы в GitHub и каталоге mcpservers.org…")}</span>
                </div>
              ) : mcpError ? (
                <p className="mcp-error">{mcpError}</p>
              ) : mcpResults.length === 0 ? (
                <p className="history-empty">
                  {mcpSearched
                    ? t(
                        "Nothing found. Try a different name or add the server locally.",
                        "Ничего не найдено. Попробуйте другое название или добавьте сервер локально.",
                      )
                    : t("Enter a query to search MCP servers.", "Введите запрос для поиска MCP-серверов.")}
                </p>
              ) : (
                <div className="mcp-catalog-list">
                  {mcpResults.map((entry) => {
                    const added =
                      mcpAddedIds.has(entry.id) ||
                      services.some(
                        (service) =>
                          service.name.toLowerCase() ===
                          entry.suggestedName.toLowerCase(),
                      );
                    const adding = mcpAddingId === entry.id;
                    return (
                      <div key={entry.id} className="mcp-catalog-card">
                        <div className="mcp-catalog-head">
                          <div className="mcp-catalog-copy">
                            <span className="mcp-catalog-name">{entry.name}</span>
                            <span className="mcp-catalog-meta">
                              {entry.category} · ★{" "}
                              {entry.stars >= 1000
                                ? `${(entry.stars / 1000).toFixed(1)}k`
                                : entry.stars}{" "}
                              · {entry.repo}
                            </span>
                          </div>
                          <div className="mcp-catalog-actions">
                            <button
                              type="button"
                              className="btn-secondary"
                              onClick={() => void openSource(entry.url).catch(() => {})}
                            >
                              {t("Repository", "Репозиторий")}
                            </button>
                            {added ? (
                              <button
                                type="button"
                                className="mcp-added-button"
                                disabled
                                aria-label={t("{name}: already added", "{name}: уже добавлено", {
                                  name: entry.name,
                                })}
                              >
                                <Icon name="check" className="h-4 w-4" />
                                {t("Added", "Добавлено")}
                              </button>
                            ) : (
                              <button
                                type="button"
                                className="btn-primary"
                                disabled={adding}
                                onClick={() => void addCatalogEntry(entry)}
                              >
                                {adding ? t("Adding...", "Добавляю...") : t("Add", "Добавить")}
                              </button>
                            )}
                          </div>
                        </div>
                        {entry.description && (
                          <p className="mcp-catalog-desc">{entry.description}</p>
                        )}
                        <div className="mcp-catalog-tags">
                          {entry.install ? (
                            <span className="api-key-badge is-app">
                              {entry.install.command}
                            </span>
                          ) : (
                            <span className="api-key-badge is-env">
                              {t("configure manually", "настроить вручную")}
                            </span>
                          )}
                          {entry.installNote && (
                            <span className="mcp-catalog-note">
                              {entry.installNote}
                            </span>
                          )}
                          <button
                            type="button"
                            className="mcp-link-button"
                            onClick={() =>
                              void openSource(entry.catalogUrl).catch(() => {})
                            }
                          >
                            mcpservers.org
                          </button>
                        </div>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>

            {!mcpFormOpen && !mcpSearching && mcpResults.length > 0 && (
              <div className="mcp-modal-footer">
                <span className="field-hint">
                  {t(
                    "The window stays open after adding — the service gets a green \"Added\" badge.",
                    "Окно останется открытым после добавления — у сервиса появится зелёная отметка «Добавлено».",
                  )}
                </span>
                <button type="button" className="btn-secondary" onClick={closeMcpModal}>
                  {t("Close", "Закрыть")}
                </button>
              </div>
            )}
          </div>
        </div>
      )}
    </div>
  );
}
