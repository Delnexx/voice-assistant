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

const actionKinds: { id: string; label: string; placeholder: string }[] = [
  { id: "open_app", label: "Открыть приложение", placeholder: "Например: VS Code" },
  { id: "open_url", label: "Открыть сайт", placeholder: "https://..." },
  { id: "set_volume", label: "Установить громкость", placeholder: "30" },
  { id: "switch_output", label: "Переключить звук", placeholder: "наушники / колонки" },
  {
    id: "close_windows",
    label: "Закрыть окна",
    placeholder: "Заголовок окна; пусто — свернуть все",
  },
  { id: "run_command", label: "Выполнить команду", placeholder: "Например: code ." },
];

function appLabel(name: string): string {
  const key = name.replace(/\.exe$/i, "").trim().toLowerCase();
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
        if (active) setError("Не удалось загрузить список программ.");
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
      onNotice("Список программ и папок обновлён.");
    } catch {
      setError("Не удалось обновить список. Попробуйте ещё раз.");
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
          ? "Автозапуск вместе с Windows включён."
          : "Автозапуск вместе с Windows отключён.",
      );
    } catch (err) {
      onNotice(String(err).replace(/^Error:\s*/i, "") || "Не удалось изменить автозапуск.");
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
      onNotice(`Горячая клавиша изменена: ${saved.system.hotkey}`);
    } catch (err) {
      setHotkeyValue(previous);
      onNotice(String(err).replace(/^Error:\s*/i, "") || "Не удалось назначить клавишу.");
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
    addScenario({
      name: "Режим работы",
      trigger: "Режим работы",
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
      onNotice("Сценарии сохранены.");
    } catch {
      onNotice("Не удалось сохранить сценарии.");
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
                <h2 className="card-title">Поведение приложения</h2>
                <p className="card-desc">Автозапуск, трей и запуск окна</p>
              </div>
            </div>
          </div>
          <div className="toggle-list">
            <div className="toggle-row">
              <div className="toggle-row-copy">
                <span className="toggle-row-title">Автозапуск вместе с Windows</span>
                <span className="field-hint">
                  Добавляет JARVIS в автозагрузку текущего пользователя.
                </span>
              </div>
              <Toggle
                checked={autostart}
                disabled={autostartBusy}
                onChange={(enabled) => void toggleAutostart(enabled)}
                label="Автозапуск вместе с Windows"
              />
            </div>
            <div className="toggle-row">
              <div className="toggle-row-copy">
                <span className="toggle-row-title">Запускать свёрнутым в трей</span>
                <span className="field-hint">
                  При старте окно не показывается — JARVIS ждёт в трее и на горячей
                  клавише.
                </span>
              </div>
              <Toggle
                checked={settings.system.start_minimized}
                onChange={(start_minimized) => saveSystem({ start_minimized })}
                label="Запускать свёрнутым в трей"
              />
            </div>
            <div className="toggle-row">
              <div className="toggle-row-copy">
                <span className="toggle-row-title">Сворачивать в трей при закрытии</span>
                <span className="field-hint">
                  Кнопка закрытия окна скрывает JARVIS в трей вместо выхода.
                </span>
              </div>
              <Toggle
                checked={settings.system.close_to_tray}
                onChange={(close_to_tray) => saveSystem({ close_to_tray })}
                label="Сворачивать в трей при закрытии"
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
                <h2 className="card-title">Горячая клавиша</h2>
                <p className="card-desc">Показать окно или прервать ответ</p>
              </div>
            </div>
          </div>
          <HotkeyCapture value={hotkeyValue} onChange={(combo) => void changeHotkey(combo)} />
          <p className="card-footnote">
            Нажмите на поле и введите новое сочетание (например, Ctrl+Shift+J). Если JARVIS
            уже говорит, нажатие остановит ответ.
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
              <h2 className="card-title">Логи STT и TTS</h2>
              <p className="card-desc">
                Тайминги распознавания и синтеза речи не показываются в чате —
                включайте отдельные файлы логов для диагностики
              </p>
            </div>
          </div>
        </div>
        <div className="toggle-list">
          <div className="toggle-row">
            <div className="toggle-row-copy">
              <span className="toggle-row-title">Лог STT</span>
              <span className="field-hint">
                Пишет этапы VAD, записи, распознавания и алиасов в data/logs/stt.log.
              </span>
            </div>
            <Toggle
              checked={Boolean(settings.system.log_stt)}
              onChange={(log_stt) => saveSystem({ log_stt })}
              label="Лог STT"
            />
          </div>
          <div className="toggle-row">
            <div className="toggle-row-copy">
              <span className="toggle-row-title">Лог TTS</span>
              <span className="field-hint">
                Пишет прогрев, синтез по фразам и воспроизведение в data/logs/tts.log.
              </span>
            </div>
            <Toggle
              checked={Boolean(settings.system.log_tts)}
              onChange={(log_tts) => saveSystem({ log_tts })}
              label="Лог TTS"
            />
          </div>
        </div>
        <p className="card-footnote">
          Файлы лежат в data/logs рядом с jarvis.db, ротация — до 2 МБ на файл.
          Логи не содержат текста реплик и ключей; переключатели применяются сразу.
        </p>
      </section>

      <section className="glass-card">
        <div className="card-head">
          <div className="card-head-title">
            <span className="section-icon">
              <Icon name="spark" className="h-[18px] w-[18px]" />
            </span>
            <div>
              <h2 className="card-title">Сценарии и голосовые макросы</h2>
              <p className="card-desc">
                Когда вы произносите фразу-триггер, JARVIS выполняет цепочку действий:
                открывает приложения, меняет громкость и звук, закрывает окна
              </p>
            </div>
          </div>
          <div className="card-head-actions">
            <button type="button" className="btn-secondary" onClick={addWorkPreset}>
              <Icon name="spark" className="h-4 w-4" />
              Шаблон «Режим работы»
            </button>
            <button type="button" className="btn-secondary" onClick={() => addScenario()}>
              <Icon name="plus" className="h-4 w-4" />
              Новый сценарий
            </button>
            <button
              type="button"
              className="btn-primary"
              onClick={() => void saveScenarios()}
              disabled={scenariosBusy}
            >
              <Icon name="check" className="h-4 w-4" />
              {scenariosBusy ? "Сохраняю..." : "Сохранить сценарии"}
            </button>
          </div>
        </div>

        {scenarios.length === 0 ? (
          <div className="empty-state">
            <Icon name="spark" className="h-6 w-6 text-[#9ca3af]" />
            <p>
              Сценариев пока нет. Создайте свой или нажмите «Шаблон „Режим работы“» —
              затем скажите: «Режим работы».
            </p>
          </div>
        ) : (
          <div className="scenario-list">
            {scenarios.map((scenario, scenarioIndex) => (
              <div key={scenario.id} className="scenario-card">
                <div className="scenario-head">
                  <label className="field scenario-field">
                    <span className="field-label">Название</span>
                    <input
                      className="field-input"
                      value={scenario.name}
                      placeholder="Режим работы"
                      onChange={(event) =>
                        updateScenario(scenarioIndex, { name: event.target.value })
                      }
                    />
                  </label>
                  <label className="field scenario-field">
                    <span className="field-label">Когда я говорю</span>
                    <input
                      className="field-input"
                      value={scenario.trigger}
                      placeholder="Режим работы"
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
                      label={`Включить сценарий ${scenario.name || scenarioIndex + 1}`}
                    />
                    <button
                      type="button"
                      className="icon-button"
                      onClick={() =>
                        markScenarios(scenarios.filter((_, i) => i !== scenarioIndex))
                      }
                      aria-label="Удалить сценарий"
                      title="Удалить сценарий"
                    >
                      <Icon name="trash" className="h-4 w-4" />
                    </button>
                  </div>
                </div>

                <div className="scenario-actions">
                  <span className="field-label">Действия по порядку</span>
                  {scenario.actions.map((action, actionIndex) => {
                    const meta =
                      actionKinds.find((kind) => kind.id === action.kind) ?? actionKinds[0];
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
                          aria-label="Тип действия"
                        >
                          {actionKinds.map((kind) => (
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
                          aria-label="Значение действия"
                        />
                        <button
                          type="button"
                          className="icon-button"
                          onClick={() => removeAction(scenarioIndex, actionIndex)}
                          aria-label="Убрать действие"
                          title="Убрать действие"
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
                    Добавить действие
                  </button>
                </div>
              </div>
            ))}
          </div>
        )}
        <p className="card-footnote">
          Сценарии хранятся в data/settings.json и применяются сразу после сохранения.
          Команды из сценариев подчиняются правилам вкладки «Сервисы».
        </p>
      </section>

      <section className="glass-card">
        <div className="card-head">
          <div className="card-head-title">
            <span className="section-icon">
              <Icon name="computer" className="h-[18px] w-[18px]" />
            </span>
            <div>
              <h2 className="card-title">Программы на компьютере</h2>
              <p className="card-desc">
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
            <span className="stat-value">{loading ? "—" : scenarios.length}</span>
            <span className="stat-label">сценариев</span>
          </div>
        </div>

        <div className="mt-4">
          {loading ? (
            <p className="history-empty">Загружаю...</p>
          ) : visibleApps.length === 0 ? (
            <p className="history-empty">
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
