import { useEffect, useRef, useState } from "react";
import {
  getAutostart,
  getPcSummary,
  rescanPcMap,
  setAutostart,
  setHotkey,
  type JarvisSettings,
  type PcSummary,
  type Scenario,
  type ScenarioAction,
} from "../../lib/ipc";
import { HotkeyCapture } from "../HotkeyCapture";
import { Icon } from "../Icon";
import { useI18n, type Translate } from "../../lib/i18n";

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
  msedge: "Microsoft Edge",
  mspaint: "Paint",
  "ms-teams": "Microsoft Teams",
  outlook: "Outlook",
  powershell: "PowerShell",
  spotify: "Spotify",
  steam: "Steam",
  telegram: "Telegram",
  vscode: "Visual Studio Code",
  word: "Word",
  "7zfm": "7-Zip",
};

function actionKinds(t: Translate): { id: string; label: string; placeholder: string }[] {
  return [
    {
      id: "open_app",
      label: t("Open application", "Открыть приложение"),
      placeholder: t("For example: VS Code", "Например: VS Code"),
    },
    { id: "open_url", label: t("Open website", "Открыть сайт"), placeholder: "https://..." },
    { id: "set_volume", label: t("Set volume", "Установить громкость"), placeholder: "30" },
    {
      id: "switch_output",
      label: t("Switch audio output", "Переключить звук"),
      placeholder: t("headphones / speakers", "наушники / колонки"),
    },
    {
      id: "close_windows",
      label: t("Close windows", "Закрыть окна"),
      placeholder: t(
        "Window title; leave empty to minimize all",
        "Заголовок окна; пусто — свернуть все",
      ),
    },
    {
      id: "run_command",
      label: t("Run command", "Выполнить команду"),
      placeholder: t("For example: code .", "Например: code ."),
    },
  ];
}

function appLabel(name: string, t: Translate): string {
  const key = name.replace(/\.exe$/i, "").trim().toLowerCase();
  if (key === "explorer") return t("File Explorer", "Проводник");
  if (key === "notepad") return t("Notepad", "Блокнот");
  if (key === "photos") return t("Photos", "Фотографии");
  return appNames[key] ?? name.replace(/\.exe$/i, "").trim();
}

function newScenarioId(): string {
  try {
    if (typeof crypto !== "undefined" && "randomUUID" in crypto) {
      return `scenario-${crypto.randomUUID()}`;
    }
  } catch {
    // fall through
  }
  return `scenario-${Date.now()}-${Math.floor(Math.random() * 1_000_000)}`;
}

function Toggle({
  checked,
  onChange,
  label,
  disabled,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      className={`service-switch ${checked ? "is-on" : ""}`}
      onClick={() => onChange(!checked)}
    >
      <span />
    </button>
  );
}

export default function SystemTab({
  settings,
  hotkey,
  onSave,
  onNotice,
}: {
  settings: JarvisSettings;
  hotkey: string;
  onSave: (settings: JarvisSettings) => Promise<void>;
  onNotice: (message: string) => void;
}) {
  const { t } = useI18n();
  const kinds = actionKinds(t);
  const [summary, setSummary] = useState<PcSummary>(emptySummary);
  const [loading, setLoading] = useState(true);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const [autostart, setAutostartState] = useState(settings.system.start_with_windows);
  const [autostartBusy, setAutostartBusy] = useState(false);
  const [hotkeyValue, setHotkeyValue] = useState(settings.system.hotkey || hotkey);
  const [scenarios, setScenarios] = useState<Scenario[]>(settings.scenarios);
  const [scenariosBusy, setScenariosBusy] = useState(false);
  const scenariosDirty = useRef(false);

  useEffect(() => {
    let active = true;
    setLoading(true);
    void getPcSummary()
      .then((next) => {
        if (active) setSummary(next);
      })
      .catch(() => {
        if (active) setError(t("Failed to load the list of programs.", "Не удалось загрузить список программ."));
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    void getAutostart()
      .then((enabled) => {
        if (active) setAutostartState(enabled);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    setHotkeyValue(settings.system.hotkey || hotkey);
  }, [hotkey, settings.system.hotkey]);

  useEffect(() => {
    if (!scenariosDirty.current) setScenarios(settings.scenarios);
  }, [settings.scenarios]);

  const refresh = async () => {
    setBusy(true);
    setError("");
    try {
      setSummary(await rescanPcMap());
      onNotice(t("The list of programs and folders has been updated.", "Список программ и папок обновлён."));
    } catch {
      setError(t("Failed to refresh the list. Please try again.", "Не удалось обновить список. Попробуйте ещё раз."));
    } finally {
      setBusy(false);
    }
  };

  const saveSystem = (partial: Partial<JarvisSettings["system"]>) => {
    void onSave({ ...settings, system: { ...settings.system, ...partial } });
  };

  const toggleAutostart = async (enabled: boolean) => {
    setAutostartBusy(true);
    try {
      const saved = await setAutostart(enabled);
      setAutostartState(saved.system.start_with_windows);
      onNotice(
        enabled
          ? t("Launch at Windows startup enabled.", "Автозапуск вместе с Windows включён.")
          : t("Launch at Windows startup disabled.", "Автозапуск вместе с Windows отключён."),
      );
    } catch (err) {
      onNotice(
        String(err).replace(/^Error:\s*/i, "") ||
          t("Failed to change autostart.", "Не удалось изменить автозапуск."),
      );
    } finally {
      setAutostartBusy(false);
    }
  };

  const changeHotkey = async (combo: string) => {
    const previous = hotkeyValue;
    setHotkeyValue(combo);
    try {
      const saved = await setHotkey(combo);
      setHotkeyValue(saved.system.hotkey);
      onNotice(
        t("Hotkey changed: {hotkey}", "Горячая клавиша изменена: {hotkey}", {
          hotkey: saved.system.hotkey,
        }),
      );
    } catch (err) {
      setHotkeyValue(previous);
      onNotice(
        String(err).replace(/^Error:\s*/i, "") ||
          t("Failed to assign the hotkey.", "Не удалось назначить клавишу."),
      );
    }
  };

  const markScenarios = (next: Scenario[]) => {
    scenariosDirty.current = true;
    setScenarios(next);
  };

  const addScenario = (preset?: Partial<Scenario>) => {
    markScenarios([
      ...scenarios,
      {
        id: newScenarioId(),
        name: preset?.name ?? "",
        trigger: preset?.trigger ?? "",
        enabled: preset?.enabled ?? true,
        actions: preset?.actions ?? [{ kind: "open_app", value: "" }],
      },
    ]);
  };

  const addWorkPreset = () => {
    const workMode = t("Work Mode", "Режим работы");
    addScenario({
      name: workMode,
      trigger: workMode,
      enabled: true,
      actions: [
        { kind: "open_app", value: "Visual Studio Code" },
        { kind: "open_app", value: "Brave" },
        { kind: "set_volume", value: "30" },
      ],
    });
  };

  const updateScenario = (index: number, patch: Partial<Scenario>) => {
    markScenarios(
      scenarios.map((scenario, i) =>
        i === index ? { ...scenario, ...patch } : scenario,
      ),
    );
  };

  const updateAction = (
    scenarioIndex: number,
    actionIndex: number,
    patch: Partial<ScenarioAction>,
  ) => {
    markScenarios(
      scenarios.map((scenario, i) =>
        i === scenarioIndex
          ? {
              ...scenario,
              actions: scenario.actions.map((action, j) =>
                j === actionIndex ? { ...action, ...patch } : action,
              ),
            }
          : scenario,
      ),
    );
  };

  const removeAction = (scenarioIndex: number, actionIndex: number) => {
    markScenarios(
      scenarios.map((scenario, i) =>
        i === scenarioIndex
          ? {
              ...scenario,
              actions: scenario.actions.filter((_, j) => j !== actionIndex),
            }
          : scenario,
      ),
    );
  };

  const saveScenarios = async () => {
    setScenariosBusy(true);
    try {
      await onSave({ ...settings, scenarios });
      scenariosDirty.current = false;
      onNotice(t("Scenarios saved.", "Сценарии сохранены."));
    } catch {
      onNotice(t("Failed to save scenarios.", "Не удалось сохранить сценарии."));
    } finally {
      setScenariosBusy(false);
    }
  };

  const visibleApps = summary.apps.slice(0, 18);

  return (
    <div className="settings-stack">
      <div className="grid gap-4 lg:grid-cols-2">
        <section className="glass-card">
          <div className="card-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="computer" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">{t("Application behavior", "Поведение приложения")}</h2>
                <p className="card-desc">{t("Autostart, tray, and window startup", "Автозапуск, трей и запуск окна")}</p>
              </div>
            </div>
          </div>
          <div className="toggle-list">
            <div className="toggle-row">
              <div className="toggle-row-copy">
                <span className="toggle-row-title">{t("Launch at Windows startup", "Автозапуск вместе с Windows")}</span>
                <span className="field-hint">
                  {t(
                    "Adds JARVIS to the current user's startup items.",
                    "Добавляет JARVIS в автозагрузку текущего пользователя.",
                  )}
                </span>
              </div>
              <Toggle
                checked={autostart}
                disabled={autostartBusy}
                onChange={(enabled) => void toggleAutostart(enabled)}
                label={t("Launch at Windows startup", "Автозапуск вместе с Windows")}
              />
            </div>
            <div className="toggle-row">
              <div className="toggle-row-copy">
                <span className="toggle-row-title">{t("Start minimized to tray", "Запускать свёрнутым в трей")}</span>
                <span className="field-hint">
                  {t(
                    "On startup the window stays hidden — JARVIS waits in the tray and on the hotkey.",
                    "При старте окно не показывается — JARVIS ждёт в трее и на горячей клавише.",
                  )}
                </span>
              </div>
              <Toggle
                checked={settings.system.start_minimized}
                onChange={(start_minimized) => saveSystem({ start_minimized })}
                label={t("Start minimized to tray", "Запускать свёрнутым в трей")}
              />
            </div>
            <div className="toggle-row">
              <div className="toggle-row-copy">
                <span className="toggle-row-title">{t("Minimize to tray on close", "Сворачивать в трей при закрытии")}</span>
                <span className="field-hint">
                  {t(
                    "The window close button hides JARVIS in the tray instead of exiting.",
                    "Кнопка закрытия окна скрывает JARVIS в трей вместо выхода.",
                  )}
                </span>
              </div>
              <Toggle
                checked={settings.system.close_to_tray}
                onChange={(close_to_tray) => saveSystem({ close_to_tray })}
                label={t("Minimize to tray on close", "Сворачивать в трей при закрытии")}
              />
            </div>
          </div>
        </section>

        <section className="glass-card">
          <div className="card-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="keyboard" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">{t("Hotkey", "Горячая клавиша")}</h2>
                <p className="card-desc">{t("Show the window or interrupt a response", "Показать окно или прервать ответ")}</p>
              </div>
            </div>
          </div>
          <HotkeyCapture value={hotkeyValue} onChange={(combo) => void changeHotkey(combo)} />
          <p className="card-footnote">
            {t(
              "Click the field and enter a new key combination (for example, Ctrl+Shift+J). If JARVIS is already speaking, pressing it stops the response.",
              "Нажмите на поле и введите новое сочетание (например, Ctrl+Shift+J). Если JARVIS уже говорит, нажатие остановит ответ.",
            )}
          </p>
        </section>
      </div>

      <section className="glass-card">
        <div className="card-head">
          <div className="card-head-title">
            <span className="section-icon">
              <Icon name="file" className="h-[18px] w-[18px]" />
            </span>
            <div>
              <h2 className="card-title">{t("STT and TTS logs", "Логи STT и TTS")}</h2>
              <p className="card-desc">
                {t(
                  "Speech recognition and synthesis timings are not shown in chat — enable separate log files for diagnostics",
                  "Тайминги распознавания и синтеза речи не показываются в чате — включайте отдельные файлы логов для диагностики",
                )}
              </p>
            </div>
          </div>
        </div>
        <div className="toggle-list">
          <div className="toggle-row">
            <div className="toggle-row-copy">
              <span className="toggle-row-title">{t("STT log", "Лог STT")}</span>
              <span className="field-hint">
                {t(
                  "Writes VAD, recording, recognition, and alias stages to data/logs/stt.log.",
                  "Пишет этапы VAD, записи, распознавания и алиасов в data/logs/stt.log.",
                )}
              </span>
            </div>
            <Toggle
              checked={Boolean(settings.system.log_stt)}
              onChange={(log_stt) => saveSystem({ log_stt })}
              label={t("STT log", "Лог STT")}
            />
          </div>
          <div className="toggle-row">
            <div className="toggle-row-copy">
              <span className="toggle-row-title">{t("TTS log", "Лог TTS")}</span>
              <span className="field-hint">
                {t(
                  "Writes warm-up, phrase synthesis, and playback to data/logs/tts.log.",
                  "Пишет прогрев, синтез по фразам и воспроизведение в data/logs/tts.log.",
                )}
              </span>
            </div>
            <Toggle
              checked={Boolean(settings.system.log_tts)}
              onChange={(log_tts) => saveSystem({ log_tts })}
              label={t("TTS log", "Лог TTS")}
            />
          </div>
        </div>
        <p className="card-footnote">
          {t(
            "Files live in data/logs next to jarvis.db, with rotation up to 2 MB per file. Logs do not contain utterance text or keys; toggles apply immediately.",
            "Файлы лежат в data/logs рядом с jarvis.db, ротация — до 2 МБ на файл. Логи не содержат текста реплик и ключей; переключатели применяются сразу.",
          )}
        </p>
      </section>

      <section className="glass-card">
        <div className="card-head">
          <div className="card-head-title">
            <span className="section-icon">
              <Icon name="spark" className="h-[18px] w-[18px]" />
            </span>
            <div>
              <h2 className="card-title">{t("Scenarios and voice macros", "Сценарии и голосовые макросы")}</h2>
              <p className="card-desc">
                {t(
                  "When you say the trigger phrase, JARVIS runs a chain of actions: opens apps, changes volume and audio output, and closes windows",
                  "Когда вы произносите фразу-триггер, JARVIS выполняет цепочку действий: открывает приложения, меняет громкость и звук, закрывает окна",
                )}
              </p>
            </div>
          </div>
          <div className="card-head-actions">
            <button type="button" className="btn-secondary" onClick={addWorkPreset}>
              <Icon name="spark" className="h-4 w-4" />
              {t("Work Mode template", "Шаблон «Режим работы»")}
            </button>
            <button type="button" className="btn-secondary" onClick={() => addScenario()}>
              <Icon name="plus" className="h-4 w-4" />
              {t("New scenario", "Новый сценарий")}
            </button>
            <button
              type="button"
              className="btn-primary"
              onClick={() => void saveScenarios()}
              disabled={scenariosBusy}
            >
              <Icon name="check" className="h-4 w-4" />
              {scenariosBusy ? t("Saving...", "Сохраняю...") : t("Save scenarios", "Сохранить сценарии")}
            </button>
          </div>
        </div>

        {scenarios.length === 0 ? (
          <div className="empty-state">
            <Icon name="spark" className="h-6 w-6 text-[#9ca3af]" />
            <p>
              {t(
                "No scenarios yet. Create your own or click the \"Work Mode template\" button — then say: \"Work Mode\".",
                "Сценариев пока нет. Создайте свой или нажмите «Шаблон „Режим работы“» — затем скажите: «Режим работы».",
              )}
            </p>
          </div>
        ) : (
          <div className="scenario-list">
            {scenarios.map((scenario, scenarioIndex) => (
              <div key={scenario.id} className="scenario-card">
                <div className="scenario-head">
                  <label className="field scenario-field">
                    <span className="field-label">{t("Name", "Название")}</span>
                    <input
                      className="field-input"
                      value={scenario.name}
                      placeholder={t("Work Mode", "Режим работы")}
                      onChange={(event) =>
                        updateScenario(scenarioIndex, { name: event.target.value })
                      }
                    />
                  </label>
                  <label className="field scenario-field">
                    <span className="field-label">{t("When I say", "Когда я говорю")}</span>
                    <input
                      className="field-input"
                      value={scenario.trigger}
                      placeholder={t("Work Mode", "Режим работы")}
                      onChange={(event) =>
                        updateScenario(scenarioIndex, { trigger: event.target.value })
                      }
                    />
                  </label>
                  <div className="scenario-tools">
                    <Toggle
                      checked={scenario.enabled}
                      onChange={(enabled) =>
                        updateScenario(scenarioIndex, { enabled })
                      }
                      label={t("Enable scenario {name}", "Включить сценарий {name}", {
                        name: scenario.name || scenarioIndex + 1,
                      })}
                    />
                    <button
                      type="button"
                      className="icon-button"
                      onClick={() =>
                        markScenarios(scenarios.filter((_, i) => i !== scenarioIndex))
                      }
                      aria-label={t("Delete scenario", "Удалить сценарий")}
                      title={t("Delete scenario", "Удалить сценарий")}
                    >
                      <Icon name="trash" className="h-4 w-4" />
                    </button>
                  </div>
                </div>

                <div className="scenario-actions">
                  <span className="field-label">{t("Actions in order", "Действия по порядку")}</span>
                  {scenario.actions.map((action, actionIndex) => {
                    const meta = kinds.find((kind) => kind.id === action.kind) ?? kinds[0];
                    return (
                      <div key={`${scenario.id}-${actionIndex}`} className="scenario-action-row">
                        <select
                          className="field-input scenario-action-kind"
                          value={action.kind}
                          onChange={(event) =>
                            updateAction(scenarioIndex, actionIndex, {
                              kind: event.target.value,
                            })
                          }
                          aria-label={t("Action type", "Тип действия")}
                        >
                          {kinds.map((kind) => (
                            <option key={kind.id} value={kind.id}>
                              {kind.label}
                            </option>
                          ))}
                        </select>
                        <input
                          className="field-input"
                          value={action.value}
                          placeholder={meta.placeholder}
                          inputMode={action.kind === "set_volume" ? "numeric" : undefined}
                          onChange={(event) =>
                            updateAction(scenarioIndex, actionIndex, {
                              value: event.target.value,
                            })
                          }
                          aria-label={t("Action value", "Значение действия")}
                        />
                        <button
                          type="button"
                          className="icon-button"
                          onClick={() => removeAction(scenarioIndex, actionIndex)}
                          aria-label={t("Remove action", "Убрать действие")}
                          title={t("Remove action", "Убрать действие")}
                        >
                          <Icon name="close" className="h-4 w-4" />
                        </button>
                      </div>
                    );
                  })}
                  <button
                    type="button"
                    className="btn-secondary scenario-add-action"
                    onClick={() =>
                      updateScenario(scenarioIndex, {
                        actions: [...scenario.actions, { kind: "open_app", value: "" }],
                      })
                    }
                  >
                    <Icon name="plus" className="h-4 w-4" />
                    {t("Add action", "Добавить действие")}
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
        <p className="card-footnote">
          {t(
            "Scenarios are stored in data/settings.json and apply immediately after saving. Scenario commands follow the rules on the Services tab.",
            "Сценарии хранятся в data/settings.json и применяются сразу после сохранения. Команды из сценариев подчиняются правилам вкладки «Сервисы».",
          )}
        </p>
      </section>

      <section className="glass-card">
        <div className="card-head">
          <div className="card-head-title">
            <span className="section-icon">
              <Icon name="computer" className="h-[18px] w-[18px]" />
            </span>
            <div>
              <h2 className="card-title">{t("Programs on this PC", "Программы на компьютере")}</h2>
              <p className="card-desc">
                {t(
                  "JARVIS knows the installed programs so it can open what you need faster",
                  "JARVIS знает установленные программы, чтобы быстрее открывать нужное",
                )}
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
            {busy ? t("Refreshing...", "Обновляю...") : t("Refresh list", "Обновить список")}
          </button>
        </div>

        {error && <div className="notice-banner mb-4">{error}</div>}

        <div className="grid gap-3 sm:grid-cols-3">
          <div className="stat-card">
            <span className="stat-value">{loading ? "—" : summary.apps.length}</span>
            <span className="stat-label">{t("programs", "программ")}</span>
          </div>
          <div className="stat-card">
            <span className="stat-value">{loading ? "—" : summary.folders.length}</span>
            <span className="stat-label">{t("folders", "папок")}</span>
          </div>
          <div className="stat-card">
            <span className="stat-value">{loading ? "—" : scenarios.length}</span>
            <span className="stat-label">{t("scenarios", "сценариев")}</span>
          </div>
        </div>

        <div className="mt-4">
          {loading ? (
            <p className="history-empty">{t("Loading...", "Загружаю...")}</p>
          ) : visibleApps.length === 0 ? (
            <p className="history-empty">
              {t("Nothing found yet. Click \"Refresh list\".", "Пока ничего не найдено. Нажмите «Обновить список».")}
            </p>
          ) : (
            <div className="flex flex-wrap gap-1.5">
              {visibleApps.map((app) => (
                <span key={app} className="app-chip">
                  {appLabel(app, t)}
                </span>
              ))}
              {summary.apps.length > visibleApps.length && (
                <span className="app-chip is-muted">
                  {t("+{count} more", "+{count} ещё", {
                    count: summary.apps.length - visibleApps.length,
                  })}
                </span>
              )}
            </div>
          )}
        </div>
      </section>
    </div>
  );
}
