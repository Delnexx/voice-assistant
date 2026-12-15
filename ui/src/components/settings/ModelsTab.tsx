import { useCallback, useEffect, useRef, useState } from "react";
import {
  listModels,
  listProviderModels,
  testLlm,
  type DownloadProgress,
  type JarvisSettings,
  type LlmProvider,
  type ModelStatus,
  type ProviderModelList,
  type SpeechMode,
} from "../../lib/ipc";
import { useI18n, type Translate } from "../../lib/i18n";
import { Icon } from "../Icon";
import { SegmentedControl } from "../SegmentedControl";

const providers: { id: LlmProvider; label: string; base: string; model: string }[] = [
  {
    id: "opencode",
    label: "OpenCode Go",
    base: "https://opencode.ai/inference/go",
    model: "deepseek-v4.1-flash",
  },
  { id: "openai", label: "OpenAI", base: "https://api.openai.com/v1", model: "gpt-4o" },
  {
    id: "openrouter",
    label: "OpenRouter",
    base: "https://openrouter.ai/api/v1",
    model: "openrouter/auto",
  },
  {
    id: "groq",
    label: "Groq",
    base: "https://api.groq.com/openai/v1",
    model: "llama-3.3-70b-versatile",
  },
  {
    id: "deepseek",
    label: "DeepSeek",
    base: "https://api.deepseek.com/v1",
    model: "deepseek-chat",
  },
  {
    id: "gemini",
    label: "Gemini",
    base: "https://generativelanguage.googleapis.com/v1beta/openai",
    model: "gemini-2.5-flash",
  },
  {
    id: "anthropic",
    label: "Anthropic",
    base: "https://api.anthropic.com",
    model: "claude-sonnet-4-5",
  },
  {
    id: "ollama",
    label: "Ollama / LM Studio",
    base: "http://localhost:11434/v1",
    model: "qwen3:8b",
  },
  { id: "custom", label: "Custom URL", base: "", model: "" },
];

const sttApiModels: Record<string, { id: string; label: string }[]> = {
  openai: [
    { id: "gpt-4o-mini-transcribe", label: "gpt-4o-mini-transcribe" },
    { id: "whisper-1", label: "whisper-1" },
  ],
  groq: [
    { id: "whisper-large-v3-turbo", label: "whisper-large-v3-turbo" },
    { id: "whisper-large-v3", label: "whisper-large-v3" },
  ],
  custom: [],
};

const ttsApiModels: Record<string, { id: string; label: string }[]> = {
  openai: [
    { id: "gpt-4o-mini-tts", label: "gpt-4o-mini-tts" },
    { id: "tts-1", label: "tts-1" },
  ],
  elevenlabs: [
    { id: "eleven_multilingual_v2", label: "eleven_multilingual_v2" },
    { id: "eleven_turbo_v2_5", label: "eleven_turbo_v2_5" },
  ],
  custom: [],
};

function formatSize(bytes: number, t: Translate): string {
  if (bytes <= 0) return t("calculating size", "размер уточняется");
  const mb = bytes / (1024 * 1024);
  if (mb >= 1024) return `${(mb / 1024).toFixed(1)} ${t("GB", "ГБ")}`;
  return `${Math.max(1, Math.round(mb))} ${t("MB", "МБ")}`;
}

function keySourceLabel(source: string, t: Translate): string {
  if (source === "app") return t("JARVIS key", "ключ JARVIS");
  if (source === "env") return t("environment key", "ключ из окружения");
  if (source === "local") return t("no key needed", "без ключа");
  return t("no key", "нет ключа");
}

export default function ModelsTab({
  settings,
  downloading,
  downloadProgress,
  onDownloadModel,
  onSave,
  onNotice,
}: {
  settings: JarvisSettings;
  downloading: string | null;
  downloadProgress: Record<string, DownloadProgress>;
  onDownloadModel: (id: string) => void;
  onSave: (settings: JarvisSettings) => Promise<void>;
  onNotice: (message: string) => void;
}) {
  const { t } = useI18n();
  const modeOptions: { value: SpeechMode; label: string }[] = [
    { value: "local", label: t("Local", "Локально") },
    { value: "api", label: t("Via API", "Через API") },
  ];
  const personalityPresets: {
    id: JarvisSettings["personality"]["preset"];
    title: string;
    hint: string;
  }[] = [
    {
      id: "default",
      title: t("Default", "По умолчанию"),
      hint: t(
        "Base JARVIS personality from the system prompt",
        "Базовый характер JARVIS из системного промпта",
      ),
    },
    {
      id: "concise",
      title: t("Concise assistant", "Краткий ассистент"),
      hint: t(
        "Short and to the point, no introductions or repetition",
        "Коротко и по делу, без вступлений и повторов",
      ),
    },
    {
      id: "jarvis",
      title: t("Like Jarvis from the movies", "Как Джарвис из фильма"),
      hint: t(
        "Composed, polite, with a touch of dry wit",
        "Собранный, вежливый, с лёгкой сдержанной иронией",
      ),
    },
    {
      id: "friendly",
      title: t("Friendly", "Дружелюбный"),
      hint: t(
        "Warm and easygoing communication style",
        "Тёплый и простой стиль общения",
      ),
    },
    {
      id: "custom",
      title: t("Custom text", "Свой текст"),
      hint: t(
        "Your own style and personality block",
        "Собственный блок стиля и характера",
      ),
    },
  ];
  const sttModels = [
    {
      id: "gigaam" as const,
      title: "GigaAM-v4",
      hint: t(
        "Russian and English. The familiar, lightest option.",
        "Русский и английский. Уже знакомый и самый лёгкий вариант.",
      ),
    },
    {
      id: "parakeet" as const,
      title: "Parakeet-TDT 0.6B",
      hint: t(
        "25 European languages, including Russian and English. More accurate on mixed speech.",
        "25 языков Европы, включая русский и английский. Точнее на смешанной речи.",
      ),
    },
    {
      id: "qwen" as const,
      title: "Qwen3-ASR 1.7B",
      hint: t(
        "Optional fallback engine if it is already installed.",
        "Необязательный запасной движок, если он уже установлен.",
      ),
    },
  ];
  const ttsVoices: Record<string, { id: string; label: string }[]> = {
    supertonic: [
      { id: "M1", label: t("M1 · calm", "M1 · спокойный") },
      { id: "M2", label: t("M2 · warm", "M2 · тёплый") },
      { id: "M3", label: t("M3 · natural", "M3 · естественный") },
      { id: "M4", label: t("M4 · soft", "M4 · мягкий") },
      { id: "M5", label: t("M5 · expressive", "M5 · выразительный") },
    ],
    silero: [
      { id: "baya", label: t("Baya", "Бая") },
      { id: "aidar", label: t("Aidar", "Айдар") },
      { id: "kseniya", label: t("Kseniya", "Ксения") },
      { id: "xenia", label: t("Kseniya · soft", "Ксения · мягкий") },
      { id: "eugene", label: t("Eugene", "Евгений") },
    ],
    piper: [
      {
        id: "irina",
        label: t(
          "Irina (Russian) + Lessac (English)",
          "Ирина (русский) + Lessac (английский)",
        ),
      },
    ],
  };
  const [draft, setDraft] = useState<JarvisSettings>(settings);
  const [models, setModels] = useState<ModelStatus[]>([]);
  const [testing, setTesting] = useState(false);
  const [providerModels, setProviderModels] = useState<ProviderModelList[]>([]);
  const [providerModelsLoading, setProviderModelsLoading] = useState(false);
  const [providerModelsError, setProviderModelsError] = useState("");
  const [modelSearch, setModelSearch] = useState("");
  const providerModelsSeq = useRef(0);
  const draftRef = useRef(draft);
  const saveQueue = useRef<Promise<void>>(Promise.resolve());
  const blurTimer = useRef<number | undefined>(undefined);

  const updateDraft = (next: JarvisSettings) => {
    draftRef.current = next;
    setDraft(next);
  };

  useEffect(() => {
    // Keep non-model fields (barge/island/sidebar/volume) in sync with
    // external saves/tray changes without overwriting local model edits.
    const current = draftRef.current;
    const merged: JarvisSettings = {
      ...settings,
      llm: current.llm,
      stt: current.stt,
      tts: { ...current.tts, volume: settings.tts.volume },
      personality: current.personality,
    };
    draftRef.current = merged;
    setDraft(merged);
  }, [settings]);

  const cancelBlurSave = () => {
    if (blurTimer.current !== undefined) {
      window.clearTimeout(blurTimer.current);
      blurTimer.current = undefined;
    }
  };

  const enqueueSave = useCallback(
    (next: JarvisSettings) => {
      cancelBlurSave();
      updateDraft(next);
      saveQueue.current = saveQueue.current
        .catch(() => {})
        .then(() => onSave(next))
        .catch(() => {});
    },
    [onSave],
  );

  const scheduleBlurSave = () => {
    cancelBlurSave();
    blurTimer.current = window.setTimeout(() => {
      blurTimer.current = undefined;
      enqueueSave(draftRef.current);
    }, 120);
  };

  useEffect(
    () => () => {
      if (blurTimer.current !== undefined) {
        cancelBlurSave();
        saveQueue.current = saveQueue.current
          .catch(() => {})
          .then(() => onSave(draftRef.current))
          .catch(() => {});
      }
    },
    [onSave],
  );

  const refreshModels = useCallback(() => {
    void listModels()
      .then(setModels)
      .catch(() =>
        onNotice(t("Failed to read model status.", "Не удалось прочитать состояние моделей.")),
      );
  }, [onNotice, t]);

  const refreshProviderModels = useCallback(() => {
    const current = draftRef.current;
    const requestId = ++providerModelsSeq.current;
    setProviderModelsLoading(true);
    setProviderModelsError("");
    void listProviderModels(
      current.llm.provider,
      current.llm.base_url.trim() || undefined,
    )
      .then((lists) => {
        if (requestId === providerModelsSeq.current) setProviderModels(lists);
      })
      .catch((error) => {
        if (requestId === providerModelsSeq.current) {
          setProviderModelsError(
            t("Failed to fetch model list: {error}", "Не удалось получить список моделей: {error}", {
              error: String(error).slice(0, 220),
            }),
          );
        }
      })
      .finally(() => {
        if (requestId === providerModelsSeq.current) setProviderModelsLoading(false);
      });
  }, [t]);

  useEffect(() => {
    refreshProviderModels();
  }, [draft.llm.provider, refreshProviderModels]);

  const downloadDoneKey = Object.values(downloadProgress)
    .filter((progress) => progress.done)
    .map((progress) => `${progress.id}:${progress.error ?? "ok"}`)
    .join("|");

  useEffect(() => {
    refreshModels();
  }, [refreshModels]);

  useEffect(() => {
    if (downloadDoneKey) refreshModels();
  }, [downloadDoneKey, refreshModels]);

  const provider = providers.find((item) => item.id === draft.llm.provider) ?? providers[0];
  const sttModelById = (id: string) => models.find((model) => model.id === id);

  const chooseProvider = (id: LlmProvider) => {
    const nextProvider = providers.find((item) => item.id === id) ?? providers[0];
    const current = draftRef.current;
    const group = providerModels.find((item) => item.provider === id);
    const discovered = group?.models ?? [];
    const model =
      discovered.length > 0
        ? discovered.includes(nextProvider.model)
          ? nextProvider.model
          : discovered[0]
        : nextProvider.model;
    setModelSearch("");
    enqueueSave({
      ...current,
      llm: {
        provider: id,
        base_url: nextProvider.base,
        model,
      },
    });
  };

  const chooseProviderModel = (group: ProviderModelList, modelId: string) => {
    if (!modelId) return;
    const nextProvider =
      providers.find((item) => item.id === group.provider) ?? providers[0];
    const next = {
      ...draftRef.current,
      llm: {
        provider: group.provider as LlmProvider,
        base_url: group.base_url || nextProvider.base,
        model: modelId,
      },
    };
    enqueueSave(next);
  };

  const testBrain = async () => {
    setTesting(true);
    const current = draftRef.current;
    try {
      const result = await testLlm(
        current.llm.provider,
        current.llm.base_url,
        current.llm.model,
      );
      onNotice(result);
    } catch (error) {
      onNotice(
        t("Connection failed: {error}", "Не удалось подключиться: {error}", {
          error: String(error).slice(0, 220),
        }),
      );
    } finally {
      setTesting(false);
    }
  };

  const savePersonality = (
    partial: Partial<JarvisSettings["personality"]>,
  ) => {
    enqueueSave({
      ...draftRef.current,
      personality: { ...draftRef.current.personality, ...partial },
    });
  };

  const downloadState = (id: string) => {
    const progress = downloadProgress[id];
    if (!progress?.done) return null;
    return (
      <p className={`download-state ${progress.error ? "is-error" : ""}`}>
        {progress.error ?? t("Done", "Готово")}
      </p>
    );
  };

  return (
    <div className="models-bento">
      <section className="glass-card brain-card">
        <div className="card-head">
          <div className="card-head-title">
            <span className="section-icon">
              <Icon name="spark" className="h-[18px] w-[18px]" />
            </span>
            <div>
              <h2 className="card-title">{t("Brain", "Мозг")}</h2>
              <p className="card-desc">
                {t(
                  "The language model that thinks and calls tools",
                  "Языковая модель, которая думает и вызывает инструменты",
                )}
              </p>
            </div>
          </div>
          <div className="card-head-actions">
            <button
              type="button"
              className="btn-secondary"
              onClick={() => void testBrain()}
              disabled={testing || !draft.llm.base_url.trim() || !draft.llm.model.trim()}
            >
              <Icon name="refresh" className={`h-4 w-4 ${testing ? "animate-spin" : ""}`} />
              {testing ? t("Testing...", "Проверяю...") : t("Test", "Проверить")}
            </button>
            <button
              type="button"
              className="btn-primary"
              onClick={() => enqueueSave(draftRef.current)}
            >
              <Icon name="check" className="h-4 w-4" />
              {t("Save", "Сохранить")}
            </button>
          </div>
        </div>

        <div className="brain-grid">
          <label className="field">
            <span className="field-label">{t("Provider", "Провайдер")}</span>
            <select
              className="field-input"
              value={draft.llm.provider}
              onChange={(event) => chooseProvider(event.target.value as LlmProvider)}
            >
              {providers.map((item) => (
                <option key={item.id} value={item.id}>
                  {item.id === "custom" ? t("Custom URL", "Свой адрес") : item.label}
                </option>
              ))}
            </select>
          </label>
          <label className="field">
            <span className="field-label">{t("Model name", "Название модели")}</span>
            <input
              className="field-input"
              list="brain-model-list"
              value={draft.llm.model}
              placeholder={t("For example, gpt-4o or qwen3:8b", "Например, gpt-4o или qwen3:8b")}
              onChange={(event) =>
                updateDraft({
                  ...draftRef.current,
                  llm: { ...draftRef.current.llm, model: event.target.value },
                })
              }
              onBlur={scheduleBlurSave}
            />
            <datalist id="brain-model-list">
              {(providerModels.find((item) => item.provider === draft.llm.provider)
                ?.models ?? []).map((modelId) => (
                <option key={modelId} value={modelId} />
              ))}
            </datalist>
          </label>
          <label className="field field-url">
            <span className="field-label">{t("Endpoint URL", "Адрес подключения")}</span>
            <input
              className="field-input"
              value={draft.llm.base_url}
              placeholder={provider.base || "https://…"}
              onChange={(event) =>
                updateDraft({
                  ...draftRef.current,
                  llm: { ...draftRef.current.llm, base_url: event.target.value },
                })
              }
              onBlur={() => {
                scheduleBlurSave();
                if (
                  draftRef.current.llm.provider === "custom" ||
                  draftRef.current.llm.provider === "ollama"
                ) {
                  refreshProviderModels();
                }
              }}
            />
          </label>
        </div>

        <div className="provider-models-panel">
          <div className="provider-models-head">
            <div className="provider-models-title">
              <span className="field-label">{t("Available models", "Доступные модели")}</span>
              <span className="field-hint">
                {t(
                  "Keys were found automatically in JARVIS and environment variables. Click a model to select it.",
                  "Ключи найдены автоматически в JARVIS и переменных окружения. Нажмите на модель, чтобы выбрать её.",
                )}
              </span>
            </div>
            <button
              type="button"
              className="btn-secondary provider-models-refresh"
              onClick={() => void refreshProviderModels()}
              disabled={providerModelsLoading}
            >
              <Icon
                name="refresh"
                className={`h-4 w-4 ${providerModelsLoading ? "animate-spin" : ""}`}
              />
              {providerModelsLoading ? t("Loading...", "Загружаю...") : t("Refresh", "Обновить")}
            </button>
          </div>

          {providerModelsError && (
            <p className="download-state is-error">{providerModelsError}</p>
          )}

          {providerModels.length > 0 &&
            providerModels.some((item) => item.models.length > 8) && (
              <input
                className="field-input provider-models-search"
                value={modelSearch}
                onChange={(event) => setModelSearch(event.target.value)}
                placeholder={t("Search models...", "Поиск по списку моделей...")}
                aria-label={t("Search available models", "Поиск по доступным моделям")}
              />
            )}

          {!providerModelsLoading && providerModels.length === 0 && !providerModelsError && (
            <p className="field-hint provider-models-empty">
              {t(
                "No provider keys found. Add them in the \u201cAPI Keys\u201d tab or in",
                "Ключи провайдеров не найдены. Добавьте их во вкладке «API-ключи» или в",
              )}{" "}
              <code>.env</code>{" "}
              {t("/ environment variables.", "/ переменных окружения.")}
            </p>
          )}

          {providerModels.length > 0 && (
            <div className="provider-models-groups">
              {providerModels.map((group) => {
                const isCurrent = group.provider === draft.llm.provider;
                const query = modelSearch.trim().toLowerCase();
                const filtered = query
                  ? group.models.filter((modelId) =>
                      modelId.toLowerCase().includes(query),
                    )
                  : group.models;
                const countLabel = group.error
                  ? t("error", "ошибка")
                  : group.models.length > 0
                    ? query
                      ? `${filtered.length} / ${group.models.length}`
                      : `${group.models.length}`
                    : group.configured
                      ? t("empty", "пусто")
                      : t("no key", "нет ключа");
                return (
                  <div
                    key={group.provider}
                    className={`provider-models-group ${isCurrent ? "is-active" : ""}`}
                  >
                    <div className="provider-models-group-head">
                      <button
                        type="button"
                        className="provider-models-provider"
                        aria-pressed={isCurrent}
                        onClick={() => {
                          if (!isCurrent) chooseProvider(group.provider as LlmProvider);
                        }}
                      >
                        <span className="provider-models-name">{group.label}</span>
                        <span
                          className={`provider-models-badge is-${group.key_source}`}
                        >
                          {keySourceLabel(group.key_source, t)}
                        </span>
                      </button>
                      <span className="provider-models-count">{countLabel}</span>
                    </div>
                    {group.error ? (
                      <p className="download-state is-error provider-models-message">
                        {group.error}
                      </p>
                    ) : !group.configured ? (
                      <p className="field-hint provider-models-message">
                        {t(
                          "Key not found — add it in the \u201cAPI Keys\u201d tab.",
                          "Ключ не найден — добавьте его во вкладке «API-ключи».",
                        )}
                      </p>
                    ) : filtered.length === 0 ? (
                      <p className="field-hint provider-models-message">
                        {query
                          ? t("No models match the filter.", "Ничего не найдено по фильтру.")
                          : t(
                              "The provider returned no models.",
                              "Провайдер не вернул ни одной модели.",
                            )}
                      </p>
                    ) : (
                      <div className="provider-model-list scrollbar-soft">
                        {filtered.map((modelId) => {
                          const active = isCurrent && draft.llm.model === modelId;
                          return (
                            <button
                              key={modelId}
                              type="button"
                              className={`provider-model-item ${active ? "is-selected" : ""}`}
                              aria-pressed={active}
                              title={modelId}
                              onClick={() => chooseProviderModel(group, modelId)}
                            >
                              {modelId}
                            </button>
                          );
                        })}
                      </div>
                    )}
                  </div>
                );
              })}
            </div>
          )}
        </div>

        <p className="card-footnote">
          {draft.llm.provider === "ollama"
            ? t(
                "A local server does not need a key. Make sure Ollama or LM Studio is running.",
                "Локальному серверу ключ не нужен. Убедитесь, что Ollama или LM Studio запущены.",
              )
            : t(
                "You can keep the provider's default URL or specify your own compatible one. Testing does not save the key or change the current conversation.",
                "Можно оставить адрес провайдера по умолчанию или указать свой совместимый. Проверка не сохраняет ключ и не меняет текущий диалог.",
              )}
        </p>
      </section>

      <div className="models-columns">
        <section className="glass-card models-card">
          <div className="card-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="mic" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">{t("Listening", "Слух")}</h2>
                <p className="card-desc">
                  {t(
                    "Local recognition or a fast cloud service",
                    "Локальное распознавание или быстрый облачный сервис",
                  )}
                </p>
              </div>
            </div>
            <SegmentedControl
              value={draft.stt.mode}
              options={modeOptions}
              ariaLabel={t("Speech recognition mode", "Режим распознавания речи")}
              onChange={(mode) =>
                enqueueSave({
                  ...draftRef.current,
                  stt: { ...draftRef.current.stt, mode },
                })
              }
            />
          </div>

          {draft.stt.mode === "local" ? (
            <div className="model-list">
              {sttModels.map((model) => {
                const status = sttModelById(model.id);
                const selected = draft.stt.local_model === model.id;
                const progressValue = downloadProgress[model.id];
                const busy = downloading === model.id;
                return (
                  <div
                    key={model.id}
                    className={`model-card ${selected ? "is-selected" : ""}`}
                  >
                    <button
                      type="button"
                      className="model-pick"
                      aria-pressed={selected}
                      onClick={() =>
                        enqueueSave({
                          ...draftRef.current,
                          stt: { ...draftRef.current.stt, local_model: model.id },
                        })
                      }
                    >
                      <span className="choice-dot" aria-hidden="true" />
                      <span className="model-copy">
                        <span className="model-title-row">
                          <span className="model-title">{model.title}</span>
                          {selected && (
                            <span className="active-badge">{t("Active", "Активна")}</span>
                          )}
                        </span>
                        <span className="model-hint">{model.hint}</span>
                      </span>
                    </button>
                    <div className="model-footer">
                      <span
                        className={`model-status ${status?.installed ? "is-ready" : ""}`}
                      >
                        <span className="status-dot" aria-hidden="true" />
                        {status?.installed
                          ? t("Installed · {size}", "Установлена · {size}", {
                              size: formatSize(status.size_bytes, t),
                            })
                          : t("Not downloaded · {size}", "Не скачана · {size}", {
                              size: formatSize(status?.total_bytes ?? 0, t),
                            })}
                      </span>
                      {model.id !== "qwen" && !status?.installed && (
                        <button
                          type="button"
                          className="btn-download"
                          disabled={downloading !== null}
                          onClick={() => onDownloadModel(model.id)}
                        >
                          <Icon name="download" className="h-[14px] w-[14px]" />
                          {busy ? `${progressValue?.percent ?? 0}%` : t("Download", "Скачать")}
                        </button>
                      )}
                    </div>
                    {busy && progressValue && !progressValue.done && (
                      <div className="download-track">
                        <span style={{ width: `${progressValue.percent}%` }} />
                      </div>
                    )}
                    {downloadState(model.id)}
                  </div>
                );
              })}
              <p className="card-footnote">
                {t("Models are saved to the", "Модели сохраняются в папку")}{" "}
                <code>models/stt</code>{" "}
                {t(
                  "folder next to JARVIS. You can safely interrupt a download — an incomplete file will not be used.",
                  "рядом с JARVIS. Скачивание можно безопасно прервать — недокачанный файл не попадёт в работу.",
                )}
              </p>
            </div>
          ) : (
            <div className="settings-grid">
              <label className="field">
                <span className="field-label">{t("Recognition service", "Сервис распознавания")}</span>
                <select
                  className="field-input"
                  value={draft.stt.api_provider}
                  onChange={(event) => {
                    const value = event.target.value as "openai" | "groq" | "custom";
                    const current = draftRef.current;
                    const next = {
                      ...current,
                      stt: {
                        ...current.stt,
                        api_provider: value,
                        api_base_url:
                          value === "openai"
                            ? "https://api.openai.com/v1"
                            : value === "groq"
                              ? "https://api.groq.com/openai/v1"
                              : current.stt.api_base_url,
                        api_model:
                          value === "custom"
                            ? current.stt.api_model
                            : (sttApiModels[value]?.[0]?.id ?? current.stt.api_model),
                      },
                    };
                    enqueueSave(next);
                  }}
                >
                  <option value="openai">OpenAI</option>
                  <option value="groq">Groq</option>
                  <option value="custom">{t("Custom URL", "Свой адрес")}</option>
                </select>
              </label>
              <label className="field">
                <span className="field-label">{t("Model", "Модель")}</span>
                {sttApiModels[draft.stt.api_provider]?.length ? (
                  <select
                    className="field-input"
                    value={draft.stt.api_model}
                    onChange={(event) =>
                      enqueueSave({
                        ...draftRef.current,
                        stt: { ...draftRef.current.stt, api_model: event.target.value },
                      })
                    }
                  >
                    {sttApiModels[draft.stt.api_provider].map((model) => (
                      <option key={model.id} value={model.id}>
                        {model.label}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input
                    className="field-input"
                    value={draft.stt.api_model}
                    onChange={(event) =>
                      updateDraft({
                        ...draftRef.current,
                        stt: { ...draftRef.current.stt, api_model: event.target.value },
                      })
                    }
                    onBlur={scheduleBlurSave}
                    placeholder={t("Model name", "Название модели")}
                  />
                )}
              </label>
              <label className="field settings-grid-wide">
                <span className="field-label">{t("Service URL", "Адрес сервиса")}</span>
                <input
                  className="field-input"
                  value={draft.stt.api_base_url}
                  onChange={(event) =>
                    updateDraft({
                      ...draftRef.current,
                      stt: { ...draftRef.current.stt, api_base_url: event.target.value },
                    })
                  }
                  onBlur={scheduleBlurSave}
                  placeholder="https://api.openai.com/v1"
                />
              </label>
              <label className="field">
                <span className="field-label">{t("Language", "Язык")}</span>
                <select
                  className="field-input"
                  value={draft.stt.language}
                  onChange={(event) =>
                    enqueueSave({
                      ...draftRef.current,
                      stt: { ...draftRef.current.stt, language: event.target.value },
                    })
                  }
                >
                  <option value="auto">{t("Auto-detect", "Определять сам")}</option>
                  <option value="ru">{t("Russian", "Русский")}</option>
                  <option value="en">{t("English", "Английский")}</option>
                </select>
              </label>
              <p className="card-footnote settings-grid-wide">
                {t(
                  "The key for the selected service is set in the \u201cAPI Keys\u201d tab. Audio is sent directly from JARVIS, without helper programs.",
                  "Ключ выбранного сервиса задаётся во вкладке «API-ключи». Аудио отправляется напрямую из JARVIS, без временных программ.",
                )}
              </p>
            </div>
          )}
        </section>

        <section className="glass-card models-card">
          <div className="card-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="volume" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">{t("Voice", "Голос")}</h2>
                <p className="card-desc">
                  {t("How JARVIS speaks out loud", "Чем JARVIS отвечает вслух")}
                </p>
              </div>
            </div>
            <SegmentedControl
              value={draft.tts.mode}
              options={modeOptions}
              ariaLabel={t("Speech output mode", "Режим озвучки")}
              onChange={(mode) =>
                enqueueSave({
                  ...draftRef.current,
                  tts: { ...draftRef.current.tts, mode },
                })
              }
            />
          </div>

          {draft.tts.mode === "local" ? (
            <div className="model-list">
              {(["supertonic", "silero", "piper"] as const).map((engine) => {
                const status = sttModelById(engine);
                const selected = draft.tts.local_engine === engine;
                const busy = downloading === engine;
                const progressValue = downloadProgress[engine];
                const titles: Record<string, string> = {
                  supertonic: "Supertonic 3",
                  silero: "Silero v5",
                  piper: "Piper",
                };
                return (
                  <div
                    key={engine}
                    className={`model-card ${selected ? "is-selected" : ""}`}
                  >
                    <button
                      type="button"
                      className="model-pick"
                      aria-pressed={selected}
                      onClick={() =>
                        enqueueSave({
                          ...draftRef.current,
                          tts: {
                            ...draftRef.current.tts,
                            local_engine: engine,
                            local_voice: ttsVoices[engine][0].id,
                          },
                        })
                      }
                    >
                      <span className="choice-dot" aria-hidden="true" />
                      <span className="model-copy">
                        <span className="model-title-row">
                          <span className="model-title">{titles[engine]}</span>
                          {selected && (
                            <span className="active-badge">{t("Active", "Активна")}</span>
                          )}
                        </span>
                        <span className="model-hint">
                          {engine === "piper"
                            ? t(
                                "Lightweight voice for Russian and English",
                                "Лёгкий голос для русского и английского",
                              )
                            : engine === "silero"
                              ? t(
                                  "Warm Russian voice, works offline",
                                  "Тёплый русский голос, работает офлайн",
                                )
                              : t(
                                  "Natural Russian voice with multiple timbres",
                                  "Естественный русский голос с несколькими тембрами",
                                )}
                        </span>
                      </span>
                    </button>
                    <div className="model-footer">
                      <span
                        className={`model-status ${status?.installed ? "is-ready" : ""}`}
                      >
                        <span className="status-dot" aria-hidden="true" />
                        {status?.installed
                          ? t("Installed · {size}", "Установлен · {size}", {
                              size: formatSize(status.size_bytes, t),
                            })
                          : t("Not downloaded · {size}", "Не скачан · {size}", {
                              size: formatSize(status?.total_bytes ?? 0, t),
                            })}
                      </span>
                      {!status?.installed && (
                        <button
                          type="button"
                          className="btn-download"
                          disabled={downloading !== null}
                          onClick={() => onDownloadModel(engine)}
                        >
                          <Icon name="download" className="h-[14px] w-[14px]" />
                          {busy ? `${progressValue?.percent ?? 0}%` : t("Download", "Скачать")}
                        </button>
                      )}
                    </div>
                    {busy && progressValue && !progressValue.done && (
                      <div className="download-track">
                        <span style={{ width: `${progressValue.percent}%` }} />
                      </div>
                    )}
                    {downloadState(engine)}
                    {selected && (
                      <div className="model-voice">
                        <span className="field-label">{t("Tone", "Тембр")}</span>
                        <select
                          className="field-input"
                          value={draft.tts.local_voice}
                          onChange={(event) =>
                            enqueueSave({
                              ...draftRef.current,
                              tts: {
                                ...draftRef.current.tts,
                                local_voice: event.target.value,
                              },
                            })
                          }
                        >
                          {ttsVoices[engine].map((voice) => (
                            <option key={voice.id} value={voice.id}>
                              {voice.label}
                            </option>
                          ))}
                        </select>
                      </div>
                    )}
                  </div>
                );
              })}
              <p className="card-footnote">
                {t("Voices are saved to the", "Голоса сохраняются в папку")}{" "}
                <code>models/tts</code>
                {t(
                  ". Supertonic and Silero require the",
                  ". Для Supertonic и Silero нужны папки",
                )}{" "}
                <code>supertonic-venv</code> {t("and", "и")} <code>silero-venv</code>{" "}
                {t(
                  "folders with dependencies installed — without them JARVIS will show a clear hint.",
                  "с установленными зависимостями — без них JARVIS покажет понятную подсказку.",
                )}
              </p>
            </div>
          ) : (
            <div className="settings-grid">
              <label className="field">
                <span className="field-label">{t("Speech service", "Сервис озвучки")}</span>
                <select
                  className="field-input"
                  value={draft.tts.api_provider}
                  onChange={(event) => {
                    const value = event.target.value as "openai" | "elevenlabs" | "custom";
                    const current = draftRef.current;
                    enqueueSave({
                      ...current,
                      tts: {
                        ...current.tts,
                        api_provider: value,
                        api_base_url:
                          value === "openai"
                            ? "https://api.openai.com/v1"
                            : value === "elevenlabs"
                              ? "https://api.elevenlabs.io"
                              : current.tts.api_base_url,
                        api_model: ttsApiModels[value]?.[0]?.id ?? current.tts.api_model,
                        api_voice:
                          value === "elevenlabs" ? "21m00Tcm4TlvDq8ikWAM" : "alloy",
                      },
                    });
                  }}
                >
                  <option value="openai">OpenAI</option>
                  <option value="elevenlabs">ElevenLabs</option>
                  <option value="custom">{t("Custom URL", "Свой адрес")}</option>
                </select>
              </label>
              <label className="field">
                <span className="field-label">{t("Model", "Модель")}</span>
                {ttsApiModels[draft.tts.api_provider]?.length ? (
                  <select
                    className="field-input"
                    value={draft.tts.api_model}
                    onChange={(event) =>
                      enqueueSave({
                        ...draftRef.current,
                        tts: { ...draftRef.current.tts, api_model: event.target.value },
                      })
                    }
                  >
                    {ttsApiModels[draft.tts.api_provider].map((model) => (
                      <option key={model.id} value={model.id}>
                        {model.label}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input
                    className="field-input"
                    value={draft.tts.api_model}
                    onChange={(event) =>
                      updateDraft({
                        ...draftRef.current,
                        tts: { ...draftRef.current.tts, api_model: event.target.value },
                      })
                    }
                    onBlur={scheduleBlurSave}
                    placeholder={t("Model name", "Название модели")}
                  />
                )}
              </label>
              <label className="field">
                <span className="field-label">{t("Voice", "Голос")}</span>
                <input
                  className="field-input"
                  value={draft.tts.api_voice}
                  onChange={(event) =>
                    updateDraft({
                      ...draftRef.current,
                      tts: { ...draftRef.current.tts, api_voice: event.target.value },
                    })
                  }
                  onBlur={scheduleBlurSave}
                  placeholder={
                    draft.tts.api_provider === "elevenlabs"
                      ? t("Voice ID", "Идентификатор голоса")
                      : "alloy"
                  }
                />
              </label>
              <label className="field">
                <span className="field-label">{t("Service URL", "Адрес сервиса")}</span>
                <input
                  className="field-input"
                  value={draft.tts.api_base_url}
                  onChange={(event) =>
                    updateDraft({
                      ...draftRef.current,
                      tts: { ...draftRef.current.tts, api_base_url: event.target.value },
                    })
                  }
                  onBlur={scheduleBlurSave}
                  placeholder="https://api.openai.com/v1"
                />
              </label>
              <p className="card-footnote settings-grid-wide">
                {t(
                  "For ElevenLabs, enter the voice ID from your account dashboard. The key for the selected service is set in the \u201cAPI Keys\u201d tab.",
                  "Для ElevenLabs укажите идентификатор голоса из личного кабинета. Ключ выбранного сервиса задаётся во вкладке «API-ключи».",
                )}
              </p>
            </div>
          )}
        </section>
      </div>

      <section className="glass-card personality-card">
        <div className="card-head">
          <div className="card-head-title">
            <span className="section-icon">
              <Icon name="spark" className="h-[18px] w-[18px]" />
            </span>
            <div>
              <h2 className="card-title">{t("Personality and response style", "Характер и стиль ответов")}</h2>
              <p className="card-desc">
                {t(
                  "Quick personality presets or a custom system prompt — applied from the next response onward",
                  "Быстрые пресеты личности или собственный системный промпт — применяется со следующего ответа",
                )}
              </p>
            </div>
          </div>
        </div>

        <div className="personality-grid">
          {personalityPresets.map((preset) => {
            const selected = draft.personality.preset === preset.id;
            return (
              <button
                key={preset.id}
                type="button"
                className={`choice-card ${selected ? "is-selected" : ""}`}
                aria-pressed={selected}
                onClick={() => savePersonality({ preset: preset.id })}
              >
                <span className="choice-dot" aria-hidden="true" />
                <span className="min-w-0 flex-1 text-left">
                  <span className="block text-[13px] text-[#f3f4f6]">{preset.title}</span>
                  <span className="mt-1 block text-[12px] leading-relaxed text-[#9ca3af]">
                    {preset.hint}
                  </span>
                </span>
              </button>
            );
          })}
        </div>

        {draft.personality.preset === "custom" && (
          <label className="field mt-4">
            <span className="field-label">
              {t("Custom system prompt / style", "Свой системный промпт / стиль")}
            </span>
            <textarea
              className="field-input field-textarea"
              rows={4}
              value={draft.personality.custom_prompt}
              placeholder={t(
                "For example: Answer like an experienced engineer: friendly, structured, and to the point...",
                "Например: Отвечай как опытный инженер: дружелюбно, структурно и без воды...",
              )}
              onChange={(event) =>
                updateDraft({
                  ...draftRef.current,
                  personality: {
                    ...draftRef.current.personality,
                    custom_prompt: event.target.value,
                  },
                })
              }
              onBlur={() => enqueueSave(draftRef.current)}
            />
            <span className="field-hint">
              {t(
                "The text is added to the system prompt as the \u201cStyle and personality\u201d section.",
                "Текст добавляется в системный промпт как раздел «Стиль и характер».",
              )}
            </span>
          </label>
        )}

        <div className="personality-footer">
          <div className="toggle-row">
            <div className="toggle-row-copy">
              <span className="toggle-row-title">
                {t("Keep voice replies as brief as possible", "Отвечать максимально кратко при голосе")}
              </span>
              <span className="field-hint">
                {t(
                  "Asks the model to reply by voice in 1–3 short sentences so it does not read out walls of text.",
                  "Просит модель отвечать голосом в 1–3 коротких предложениях, чтобы не зачитывать длинные простыни.",
                )}
              </span>
            </div>
            <button
              type="button"
              role="switch"
              aria-checked={draft.personality.voice_concise}
              aria-label={t("Keep voice replies as brief as possible", "Отвечать максимально кратко при голосе")}
              className={`service-switch ${draft.personality.voice_concise ? "is-on" : ""}`}
              onClick={() =>
                savePersonality({ voice_concise: !draft.personality.voice_concise })
              }
            >
              <span />
            </button>
          </div>
        </div>
      </section>
    </div>
  );
}
