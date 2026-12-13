import { useCallback, useEffect, useState } from "react";
import {
  downloadModel,
  listModels,
  listenDownloadProgress,
  testLlm,
  type DownloadProgress,
  type JarvisSettings,
  type LlmProvider,
  type ModelStatus,
  type SpeechMode,
} from "../../lib/ipc";
import { Icon } from "../Icon";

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
  { id: "custom", label: "Свой адрес", base: "", model: "" },
];

const sttModels = [
  {
    id: "gigaam" as const,
    title: "GigaAM-v4",
    hint: "Русский и английский. Уже знакомый и самый лёгкий вариант.",
  },
  {
    id: "parakeet" as const,
    title: "Parakeet-TDT 0.6B",
    hint: "25 языков Европы, включая русский и английский. Точнее на смешанной речи.",
  },
  {
    id: "qwen" as const,
    title: "Qwen3-ASR 1.7B",
    hint: "Необязательный запасной движок, если он уже установлен.",
  },
];

const ttsVoices: Record<string, { id: string; label: string }[]> = {
  supertonic: [
    { id: "M1", label: "M1 · спокойный" },
    { id: "M2", label: "M2 · тёплый" },
    { id: "M3", label: "M3 · естественный" },
    { id: "M4", label: "M4 · мягкий" },
    { id: "M5", label: "M5 · выразительный" },
  ],
  silero: [
    { id: "baya", label: "Бая" },
    { id: "aidar", label: "Айдар" },
    { id: "kseniya", label: "Ксения" },
    { id: "xenia", label: "Ксения · мягкий" },
    { id: "eugene", label: "Евгений" },
  ],
  piper: [{ id: "irina", label: "Ирина (русский) + Lessac (английский)" }],
};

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

function formatSize(bytes: number): string {
  if (bytes <= 0) return "размер уточняется";
  const mb = bytes / (1024 * 1024);
  if (mb >= 1024) return `${(mb / 1024).toFixed(1)} ГБ`;
  return `${Math.max(1, Math.round(mb))} МБ`;
}

function modeButton(
  value: SpeechMode,
  current: SpeechMode,
  label: string,
  onSelect: (mode: SpeechMode) => void,
) {
  return (
    <button
      type="button"
      className={`mode-pill ${current === value ? "is-selected" : ""}`}
      onClick={() => onSelect(value)}
    >
      {label}
    </button>
  );
}

export default function ModelsTab({
  settings,
  onSave,
  onNotice,
}: {
  settings: JarvisSettings;
  onSave: (settings: JarvisSettings) => Promise<void>;
  onNotice: (message: string) => void;
}) {
  const [draft, setDraft] = useState<JarvisSettings>(settings);
  const [models, setModels] = useState<ModelStatus[]>([]);
  const [progress, setProgress] = useState<Record<string, DownloadProgress>>({});
  const [downloading, setDownloading] = useState<string | null>(null);
  const [testing, setTesting] = useState(false);

  useEffect(() => {
    setDraft(settings);
  }, [settings]);

  const refreshModels = useCallback(() => {
    void listModels()
      .then(setModels)
      .catch(() => onNotice("Не удалось прочитать состояние моделей."));
  }, [onNotice]);

  useEffect(() => {
    refreshModels();
    let stop = () => {};
    void listenDownloadProgress((event) => {
      setProgress((current) => ({ ...current, [event.id]: event }));
      if (event.done) {
        setDownloading((current) => (current === event.id ? null : current));
        refreshModels();
        if (event.error) onNotice(event.error);
        else onNotice("Модель установлена.");
      }
    }).then((unlisten) => {
      stop = unlisten;
    });
    return () => stop();
  }, [onNotice, refreshModels]);

  const persist = async (next: JarvisSettings) => {
    setDraft(next);
    try {
      await onSave(next);
    } catch {
      onNotice("Не удалось сохранить настройки модели.");
    }
  };

  const provider = providers.find((item) => item.id === draft.llm.provider) ?? providers[0];
  const sttModelById = (id: string) => models.find((model) => model.id === id);

  const chooseProvider = (id: LlmProvider) => {
    const nextProvider = providers.find((item) => item.id === id) ?? providers[0];
    const next = {
      ...draft,
      llm: {
        provider: id,
        base_url: nextProvider.base,
        model: nextProvider.model,
      },
    };
    void persist(next);
  };

  const download = async (id: string) => {
    setDownloading(id);
    try {
      await downloadModel(id);
      refreshModels();
    } catch (error) {
      onNotice(String(error));
    } finally {
      setDownloading((current) => (current === id ? null : current));
    }
  };

  const testBrain = async () => {
    setTesting(true);
    try {
      const result = await testLlm(
        draft.llm.provider,
        draft.llm.base_url,
        draft.llm.model,
      );
      onNotice(result);
    } catch (error) {
      onNotice(`Не удалось подключиться: ${String(error).slice(0, 220)}`);
    } finally {
      setTesting(false);
    }
  };

  return (
    <div className="settings-stack">
      <section className="glass-card p-5">
        <div className="mb-4 flex items-center gap-2.5">
          <span className="section-icon">
            <Icon name="spark" className="h-[17px] w-[17px]" />
          </span>
          <div>
            <h2 className="text-[13px] font-medium text-slate-100">Мозг</h2>
            <p className="text-[10.5px] text-slate-500">
              Языковая модель, которая думает и вызывает инструменты
            </p>
          </div>
        </div>

        <div className="settings-grid">
          <label className="field">
            <span className="field-label">Провайдер</span>
            <select
              className="field-input"
              value={draft.llm.provider}
              onChange={(event) => chooseProvider(event.target.value as LlmProvider)}
            >
              {providers.map((item) => (
                <option key={item.id} value={item.id}>
                  {item.label}
                </option>
              ))}
            </select>
          </label>
          <label className="field">
            <span className="field-label">Название модели</span>
            <input
              className="field-input"
              value={draft.llm.model}
              placeholder="Например, gpt-4o или qwen3:8b"
              onChange={(event) =>
                setDraft({ ...draft, llm: { ...draft.llm, model: event.target.value } })
              }
              onBlur={() => void persist(draft)}
            />
          </label>
          <label className="field settings-grid-wide">
            <span className="field-label">Адрес подключения</span>
            <input
              className="field-input"
              value={draft.llm.base_url}
              placeholder={provider.base || "https://…"}
              onChange={(event) =>
                setDraft({ ...draft, llm: { ...draft.llm, base_url: event.target.value } })
              }
              onBlur={() => void persist(draft)}
            />
            <span className="field-hint">
              {draft.llm.provider === "ollama"
                ? "Локальному серверу ключ не нужен. Убедитесь, что Ollama или LM Studio запущены."
                : "Можно оставить адрес провайдера по умолчанию или указать свой совместимый."}
            </span>
          </label>
        </div>

        <div className="mt-4 flex flex-wrap items-center gap-2">
          <button
            type="button"
            className="glass-button"
            onClick={() => void persist(draft)}
          >
            Сохранить
          </button>
          <button
            type="button"
            className="glass-button"
            onClick={() => void testBrain()}
            disabled={testing || !draft.llm.base_url.trim() || !draft.llm.model.trim()}
          >
            <Icon name="refresh" className={`h-4 w-4 ${testing ? "animate-spin" : ""}`} />
            {testing ? "Проверяю..." : "Проверить"}
          </button>
          <span className="text-[10px] text-slate-600">
            Проверка не сохраняет ключ и не меняет текущий диалог.
          </span>
        </div>
      </section>

      <section className="glass-card p-5">
        <div className="mb-4 flex items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <span className="section-icon">
              <Icon name="mic" className="h-[17px] w-[17px]" />
            </span>
            <div>
              <h2 className="text-[13px] font-medium text-slate-100">Слух</h2>
              <p className="text-[10.5px] text-slate-500">
                Локальное распознавание или быстрый облачный сервис
              </p>
            </div>
          </div>
          <div className="mode-switch">
            {modeButton("local", draft.stt.mode, "Локально", (mode) =>
              void persist({ ...draft, stt: { ...draft.stt, mode } }),
            )}
            {modeButton("api", draft.stt.mode, "Через API", (mode) =>
              void persist({ ...draft, stt: { ...draft.stt, mode } }),
            )}
          </div>
        </div>

        {draft.stt.mode === "local" ? (
          <div className="space-y-2.5">
            {sttModels.map((model) => {
              const status = sttModelById(model.id);
              const selected = draft.stt.local_model === model.id;
              const progressValue = progress[model.id];
              const busy = downloading === model.id;
              return (
                <div
                  key={model.id}
                  className={`model-row ${selected ? "is-selected" : ""}`}
                >
                  <button
                    type="button"
                    className="model-pick"
                    onClick={() =>
                      void persist({
                        ...draft,
                        stt: { ...draft.stt, local_model: model.id },
                      })
                    }
                  >
                    <span className="choice-dot" />
                    <span className="min-w-0 flex-1 text-left">
                      <span className="block text-[12px] text-slate-100">{model.title}</span>
                      <span className="mt-0.5 block text-[10px] leading-relaxed text-slate-500">
                        {model.hint}
                      </span>
                    </span>
                  </button>
                  <div className="model-actions">
                    <span className={`install-badge ${status?.installed ? "is-ready" : ""}`}>
                      {status?.installed
                        ? `Установлена · ${formatSize(status.size_bytes)}`
                        : `Не скачана · ${formatSize(status?.total_bytes ?? 0)}`}
                    </span>
                    {model.id !== "qwen" && !status?.installed && (
                      <button
                        type="button"
                        className="glass-button"
                        disabled={busy}
                        onClick={() => void download(model.id)}
                      >
                        {busy ? `${progressValue?.percent ?? 0}%` : "Скачать"}
                      </button>
                    )}
                  </div>
                  {busy && progressValue && !progressValue.done && (
                    <div className="download-track">
                      <span style={{ width: `${progressValue.percent}%` }} />
                    </div>
                  )}
                </div>
              );
            })}
            <p className="text-[10px] leading-relaxed text-slate-600">
              Модели сохраняются в папку <code>models/stt</code> рядом с JARVIS.
              Скачивание можно безопасно прервать — недокачанный файл не попадёт в работу.
            </p>
          </div>
        ) : (
          <div className="settings-grid">
            <label className="field">
              <span className="field-label">Сервис распознавания</span>
              <select
                className="field-input"
                value={draft.stt.api_provider}
                onChange={(event) => {
                  const value = event.target.value as "openai" | "groq" | "custom";
                  const next = {
                    ...draft,
                    stt: {
                      ...draft.stt,
                      api_provider: value,
                      api_base_url:
                        value === "openai"
                          ? "https://api.openai.com/v1"
                          : value === "groq"
                            ? "https://api.groq.com/openai/v1"
                            : draft.stt.api_base_url,
                      api_model:
                        value === "custom"
                          ? draft.stt.api_model
                          : (sttApiModels[value]?.[0]?.id ?? draft.stt.api_model),
                    },
                  };
                  void persist(next);
                }}
              >
                <option value="openai">OpenAI</option>
                <option value="groq">Groq</option>
                <option value="custom">Свой адрес</option>
              </select>
            </label>
            <label className="field">
              <span className="field-label">Модель</span>
              {sttApiModels[draft.stt.api_provider]?.length ? (
                <select
                  className="field-input"
                  value={draft.stt.api_model}
                  onChange={(event) =>
                    void persist({
                      ...draft,
                      stt: { ...draft.stt, api_model: event.target.value },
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
                    setDraft({
                      ...draft,
                      stt: { ...draft.stt, api_model: event.target.value },
                    })
                  }
                  onBlur={() => void persist(draft)}
                  placeholder="Название модели"
                />
              )}
            </label>
            <label className="field settings-grid-wide">
              <span className="field-label">Адрес сервиса</span>
              <input
                className="field-input"
                value={draft.stt.api_base_url}
                onChange={(event) =>
                  setDraft({
                    ...draft,
                    stt: { ...draft.stt, api_base_url: event.target.value },
                  })
                }
                onBlur={() => void persist(draft)}
                placeholder="https://api.openai.com/v1"
              />
            </label>
            <label className="field">
              <span className="field-label">Язык</span>
              <select
                className="field-input"
                value={draft.stt.language}
                onChange={(event) =>
                  void persist({
                    ...draft,
                    stt: { ...draft.stt, language: event.target.value },
                  })
                }
              >
                <option value="auto">Определять сам</option>
                <option value="ru">Русский</option>
                <option value="en">Английский</option>
              </select>
            </label>
            <p className="field-hint settings-grid-wide">
              Ключ выбранного сервиса задаётся во вкладке «API-ключи». Аудио отправляется
              напрямую из JARVIS, без временных программ.
            </p>
          </div>
        )}
      </section>

      <section className="glass-card p-5">
        <div className="mb-4 flex items-center justify-between gap-3">
          <div className="flex items-center gap-2.5">
            <span className="section-icon">
              <Icon name="volume" className="h-[17px] w-[17px]" />
            </span>
            <div>
              <h2 className="text-[13px] font-medium text-slate-100">Голос</h2>
              <p className="text-[10.5px] text-slate-500">
                Чем JARVIS отвечает вслух
              </p>
            </div>
          </div>
          <div className="mode-switch">
            {modeButton("local", draft.tts.mode, "Локально", (mode) =>
              void persist({ ...draft, tts: { ...draft.tts, mode } }),
            )}
            {modeButton("api", draft.tts.mode, "Через API", (mode) =>
              void persist({ ...draft, tts: { ...draft.tts, mode } }),
            )}
          </div>
        </div>

        {draft.tts.mode === "local" ? (
          <div className="space-y-2.5">
            {(["supertonic", "silero", "piper"] as const).map((engine) => {
              const status = sttModelById(engine);
              const selected = draft.tts.local_engine === engine;
              const busy = downloading === engine;
              const progressValue = progress[engine];
              const titles: Record<string, string> = {
                supertonic: "Supertonic 3",
                silero: "Silero v5",
                piper: "Piper",
              };
              return (
                <div key={engine} className={`model-row ${selected ? "is-selected" : ""}`}>
                  <button
                    type="button"
                    className="model-pick"
                    onClick={() =>
                      void persist({
                        ...draft,
                        tts: {
                          ...draft.tts,
                          local_engine: engine,
                          local_voice: ttsVoices[engine][0].id,
                        },
                      })
                    }
                  >
                    <span className="choice-dot" />
                    <span className="min-w-0 flex-1 text-left">
                      <span className="block text-[12px] text-slate-100">{titles[engine]}</span>
                      <span className="mt-0.5 block text-[10px] leading-relaxed text-slate-500">
                        {engine === "piper"
                          ? "Лёгкий голос для русского и английского"
                          : engine === "silero"
                            ? "Тёплый русский голос, работает офлайн"
                            : "Естественный русский голос с несколькими тембрами"}
                      </span>
                    </span>
                  </button>
                  <div className="model-actions">
                    <span className={`install-badge ${status?.installed ? "is-ready" : ""}`}>
                      {status?.installed
                        ? `Установлен · ${formatSize(status.size_bytes)}`
                        : `Не скачан · ${formatSize(status?.total_bytes ?? 0)}`}
                    </span>
                    {!status?.installed && engine !== "piper" && (
                      <button
                        type="button"
                        className="glass-button"
                        disabled={busy}
                        onClick={() => void download(engine)}
                      >
                        {busy ? `${progressValue?.percent ?? 0}%` : "Скачать"}
                      </button>
                    )}
                    {engine === "piper" && !status?.installed && (
                      <button
                        type="button"
                        className="glass-button"
                        disabled={busy}
                        onClick={() => void download("piper")}
                      >
                        {busy ? `${progressValue?.percent ?? 0}%` : "Скачать"}
                      </button>
                    )}
                  </div>
                  {busy && progressValue && !progressValue.done && (
                    <div className="download-track">
                      <span style={{ width: `${progressValue.percent}%` }} />
                    </div>
                  )}
                  {selected && (
                    <div className="model-voice">
                      <span className="field-label">Тембр</span>
                      <select
                        className="field-input"
                        value={draft.tts.local_voice}
                        onChange={(event) =>
                          void persist({
                            ...draft,
                            tts: { ...draft.tts, local_voice: event.target.value },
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
            <p className="text-[10px] leading-relaxed text-slate-600">
              Голоса сохраняются в папку <code>models/tts</code>. Для Supertonic и Silero
              нужны папки <code>supertonic-venv</code> и <code>silero-venv</code> с
              установленными зависимостями — без них JARVIS покажет понятную подсказку.
            </p>
          </div>
        ) : (
          <div className="settings-grid">
            <label className="field">
              <span className="field-label">Сервис озвучки</span>
              <select
                className="field-input"
                value={draft.tts.api_provider}
                onChange={(event) => {
                  const value = event.target.value as "openai" | "elevenlabs" | "custom";
                  void persist({
                    ...draft,
                    tts: {
                      ...draft.tts,
                      api_provider: value,
                      api_base_url:
                        value === "openai"
                          ? "https://api.openai.com/v1"
                          : value === "elevenlabs"
                            ? "https://api.elevenlabs.io"
                            : draft.tts.api_base_url,
                      api_model: ttsApiModels[value]?.[0]?.id ?? draft.tts.api_model,
                      api_voice:
                        value === "elevenlabs" ? "21m00Tcm4TlvDq8ikWAM" : "alloy",
                    },
                  });
                }}
              >
                <option value="openai">OpenAI</option>
                <option value="elevenlabs">ElevenLabs</option>
                <option value="custom">Свой адрес</option>
              </select>
            </label>
            <label className="field">
              <span className="field-label">Модель</span>
              {ttsApiModels[draft.tts.api_provider]?.length ? (
                <select
                  className="field-input"
                  value={draft.tts.api_model}
                  onChange={(event) =>
                    void persist({
                      ...draft,
                      tts: { ...draft.tts, api_model: event.target.value },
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
                    setDraft({
                      ...draft,
                      tts: { ...draft.tts, api_model: event.target.value },
                    })
                  }
                  onBlur={() => void persist(draft)}
                  placeholder="Название модели"
                />
              )}
            </label>
            <label className="field">
              <span className="field-label">Голос</span>
              <input
                className="field-input"
                value={draft.tts.api_voice}
                onChange={(event) =>
                  setDraft({
                    ...draft,
                    tts: { ...draft.tts, api_voice: event.target.value },
                  })
                }
                onBlur={() => void persist(draft)}
                placeholder={
                  draft.tts.api_provider === "elevenlabs" ? "Идентификатор голоса" : "alloy"
                }
              />
            </label>
            <label className="field">
              <span className="field-label">Адрес сервиса</span>
              <input
                className="field-input"
                value={draft.tts.api_base_url}
                onChange={(event) =>
                  setDraft({
                    ...draft,
                    tts: { ...draft.tts, api_base_url: event.target.value },
                  })
                }
                onBlur={() => void persist(draft)}
                placeholder="https://api.openai.com/v1"
              />
            </label>
            <p className="field-hint settings-grid-wide">
              Для ElevenLabs укажите идентификатор голоса из личного кабинета.
              Ключ выбранного сервиса задаётся во вкладке «API-ключи».
            </p>
          </div>
        )}
      </section>
    </div>
  );
}
