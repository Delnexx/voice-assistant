import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type ClipboardEvent,
  type FormEvent,
  type MutableRefObject,
} from "react";
import {
  deleteChatSession,
  exportChat,
  listChatSessions,
  loadChatSession,
  newChat,
  openSource,
  type AssistantState,
  type AudioLevel,
  type ChatAttachmentInput,
  type ChatSessionSummary,
  type LlmTiming,
  type SourceLink,
  type ToolActivity,
  type TranscriptEntry,
} from "../lib/ipc";
import { useI18n, type AppLanguage, type Translate } from "../lib/i18n";
import { Icon } from "./Icon";
import Orb from "./Orb";

interface DialogueViewProps {
  state: AssistantState;
  transcript: TranscriptEntry[];
  levelRef: MutableRefObject<AudioLevel>;
  streaming: boolean;
  activity: ToolActivity | null;
  liveSources: SourceLink[];
  liveTrace: string[];
  liveReasoning: string;
  streamingReply: string;
  suspended: boolean;
  muted: boolean;
  input: string;
  onInput: (value: string) => void;
  onSubmit: (attachments: ChatAttachmentInput[]) => void;
  onToggleMuted: () => void;
  onInterrupt: () => void;
  onNotice: (message: string) => void;
}

const MAX_ATTACHMENTS = 4;
const MAX_IMAGE_BYTES = 8 * 1024 * 1024;
const MAX_TEXT_BYTES = 300 * 1024;

function formatTimingMs(ms: number, language: AppLanguage, t: Translate): string {
  const unit = t("ms", "мс");
  if (!Number.isFinite(ms) || ms <= 0) return `0 ${unit}`;
  if (ms < 1000) return `${Math.round(ms)} ${unit}`;
  const seconds = ms / 1000;
  const formatted = seconds < 10 ? seconds.toFixed(2) : seconds.toFixed(1);
  const localized = language === "ru-RU" ? formatted.replace(".", ",") : formatted;
  return `${localized} ${t("s", "с")}`;
}

function llmToolLabel(name: string, t: Translate): string {
  const clean = name.replace(/^mcp__/, "").replace(/^spotify__/, "Spotify: ");
  switch (name) {
    case "open_url":
      return t("Opening links", "Открытие ссылок");
    case "fetch_page":
      return t("Reading pages", "Чтение страниц");
    case "web_search":
      return t("Web search", "Поиск в интернете");
    case "open_app":
      return t("Launching apps", "Запуск приложений");
    case "get_weather":
      return t("Weather", "Погода");
    case "get_time":
      return t("Time", "Время");
    case "system_info":
      return t("PC info", "Информация о ПК");
    case "read_file":
      return t("Reading files", "Чтение файлов");
    case "list_dir":
      return t("Browsing folders", "Просмотр папок");
    case "see_screen":
      return t("Screen analysis", "Анализ экрана");
    default:
      return clean || name;
  }
}

function LlmTimingPanel({ timing }: { timing?: LlmTiming }) {
  const { t, language } = useI18n();
  const rounds = timing?.rounds ?? [];
  if (!timing || rounds.length === 0) return null;
  const format = (ms: number) => formatTimingMs(ms, language, t);
  return (
    <details className="answer-llm-timing" open>
      <summary>
        {t("Model timings: {time}", "Тайминги модели: {time}", {
          time: format(timing.total_ms),
        })}
        {timing.tools_ms > 0
          ? t(" · tools {time}", " · инструменты {time}", {
              time: format(timing.tools_ms),
            })
          : ""}
      </summary>
      <div className="llm-timing-summary">
        <span>
          {t("Model:", "Модель:")} <strong>{format(timing.total_ms)}</strong>
        </span>
        {timing.tools_ms > 0 && (
          <span>
            {t("Tools:", "Инструменты:")} <strong>{format(timing.tools_ms)}</strong>
          </span>
        )}
      </div>
      <ol className="llm-timing-rounds">
        {rounds.map((round) => (
          <li key={`round-${round.round}`} className="llm-timing-round">
            <div className="llm-timing-round-head">
              <span className="llm-timing-round-title">
                {t("Round {round}", "Раунд {round}", { round: round.round })}
              </span>
              <span className="llm-timing-chip">
                {t("wait {time}", "ожидание {time}", { time: format(round.wait_ms) })}
              </span>
              <span className="llm-timing-chip">
                {t("generation {time}", "генерация {time}", {
                  time: format(round.generation_ms),
                })}
              </span>
              <span className="llm-timing-chip is-total">
                {t("total {time}", "всего {time}", { time: format(round.total_ms) })}
              </span>
              {round.first_sentence_ms != null && (
                <span className="llm-timing-chip">
                  {t("first sentence {time}", "первая фраза {time}", {
                    time: format(round.first_sentence_ms),
                  })}
                </span>
              )}
            </div>
            {(round.tools?.length ?? 0) > 0 && (
              <ul className="llm-timing-tools">
                {round.tools!.map((tool, index) => (
                  <li key={`${tool.name}-${index}`}>
                    <span>{llmToolLabel(tool.name, t)}</span>
                    <span>{format(tool.duration_ms)}</span>
                  </li>
                ))}
              </ul>
            )}
          </li>
        ))}
      </ol>
    </details>
  );
}

function sourceDomain(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return url;
  }
}

function formatSessionTime(ts: number, language: AppLanguage): string {
  try {
    return new Date(ts).toLocaleString(language === "ru-RU" ? "ru-RU" : "en-US", {
      day: "2-digit",
      month: "short",
      hour: "2-digit",
      minute: "2-digit",
    });
  } catch {
    return "";
  }
}

function messageCountLabel(count: number, language: AppLanguage, t: Translate): string {
  if (language === "en-US") {
    return count === 1
      ? t("{count} message", "{count} сообщение", { count })
      : t("{count} messages", "{count} сообщений", { count });
  }
  const mod10 = count % 10;
  const mod100 = count % 100;
  if (mod10 === 1 && mod100 !== 11) {
    return t("{count} message", "{count} сообщение", { count });
  }
  if (mod10 >= 2 && mod10 <= 4 && (mod100 < 12 || mod100 > 14)) {
    return t("{count} messages", "{count} сообщения", { count });
  }
  return t("{count} messages", "{count} сообщений", { count });
}

function readAttachmentFile(
  file: File,
  t: Translate,
): Promise<ChatAttachmentInput | null> {
  const name =
    file.name?.trim() ||
    (file.type.startsWith("image/") ? t("Screenshot.png", "Скриншот.png") : t("File", "Файл"));
  if (file.type.startsWith("image/")) {
    return new Promise((resolve) => {
      const reader = new FileReader();
      reader.onload = () =>
        resolve({ name, kind: "image", data: String(reader.result ?? "") });
      reader.onerror = () => resolve(null);
      reader.readAsDataURL(file);
    });
  }
  const textLike =
    file.type.startsWith("text/") ||
    /\.(txt|md|json|csv|log|js|ts|tsx|jsx|rs|py|html|css|xml|ya?ml|ini|cfg|ps1|cmd|bat)$/i.test(
      file.name,
    );
  if (!textLike) return Promise.resolve(null);
  return new Promise((resolve) => {
    const reader = new FileReader();
    reader.onload = () =>
      resolve({ name, kind: "text", data: String(reader.result ?? "") });
    reader.onerror = () => resolve(null);
    reader.readAsText(file);
  });
}

function ReasoningPanel({ text, live = false }: { text?: string; live?: boolean }) {
  const { t } = useI18n();
  const value = (text ?? "").trim();
  if (!value) return null;
  return (
    <details className={`answer-reasoning${live ? " is-live" : ""}`} open>
      <summary>{live ? t("Thinking…", "Размышляю…") : t("Reasoning", "Размышления")}</summary>
      <div className="reasoning-text">{value}</div>
    </details>
  );
}

function SearchTracePanel({
  sources = [],
  trace = [],
  live = false,
}: {
  sources?: SourceLink[];
  trace?: string[];
  live?: boolean;
}) {
  const { t } = useI18n();
  const steps = trace ?? [];
  if (sources.length === 0 && steps.length === 0) return null;
  return (
    <details className={live ? "search-live" : "answer-search"} open>
      <summary>
        {sources.length > 0
          ? live
            ? t("Search progress", "Ход поиска")
            : t("Search and sources", "Поиск и источники")
          : t("Answer progress", "Ход ответа")}
        {sources.length > 0 ? ` · ${sources.length}` : ""}
      </summary>
      {steps.length > 0 && (
        <ol className="search-trace-steps">
          {steps.map((step, index) => (
            <li key={`${step}-${index}`}>{step}</li>
          ))}
        </ol>
      )}
      {sources.length > 0 && (
        <div className="search-live-list">
          {sources.map((source) => (
            <button
              key={source.url}
              type="button"
              className="search-source-card"
              title={source.url}
              onClick={() => void openSource(source.url).catch(() => {})}
            >
              <span className="search-live-head">
                <span className="search-live-title">{source.title}</span>
                <span className="search-live-domain">{sourceDomain(source.url)}</span>
              </span>
              {source.snippet && (
                <span className="search-live-snippet">{source.snippet}</span>
              )}
            </button>
          ))}
        </div>
      )}
    </details>
  );
}

export default function DialogueView({
  state,
  transcript,
  levelRef,
  streaming,
  activity,
  liveSources,
  liveTrace,
  liveReasoning,
  streamingReply,
  suspended,
  muted,
  input,
  onInput,
  onSubmit,
  onToggleMuted,
  onInterrupt,
  onNotice,
}: DialogueViewProps) {
  const { t, language } = useI18n();
  const scrollRef = useRef<HTMLDivElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const busy = state === "thinking" || state === "speaking";
  const hasConversation = transcript.length > 0 || streaming;
  const [attachments, setAttachments] = useState<ChatAttachmentInput[]>([]);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [sessions, setSessions] = useState<ChatSessionSummary[]>([]);
  const [historyLoading, setHistoryLoading] = useState(false);
  const [elapsed, setElapsed] = useState(0);

  const statusLabel: Record<AssistantState, string> = {
    idle: t("Ready to help", "Готов помочь"),
    listening: t("Listening...", "Слушаю вас..."),
    thinking: t("Thinking...", "Думаю..."),
    speaking: t("Responding...", "Отвечаю..."),
    muted: t("Microphone paused", "Микрофон на паузе"),
  };

  const statusHint: Record<AssistantState, string> = {
    idle: t('Say "Jarvis" or type a message', "Скажите «Джарвис» или напишите сообщение"),
    listening: t("Go ahead — I'm listening", "Говорите — я рядом"),
    thinking: t("Putting together an answer", "Собираю ответ"),
    speaking: t("You can interrupt by voice", "Можно перебить голосом"),
    muted: t("Click the microphone to resume", "Нажмите на микрофон, чтобы продолжить"),
  };

  const suggestions = [
    t("What can you do?", "Что ты умеешь?"),
    t("What's the weather today?", "Какая сегодня погода?"),
    t("Play some calm music", "Включи спокойную музыку"),
  ];

  useEffect(() => {
    if (!streaming) {
      setElapsed(0);
      return;
    }
    const started = Date.now();
    setElapsed(0);
    const timer = window.setInterval(() => {
      setElapsed(Math.floor((Date.now() - started) / 1000));
    }, 1000);
    return () => window.clearInterval(timer);
  }, [streaming, transcript.length]);

  const liveLabel =
    activity?.label ??
    (streamingReply.trim()
      ? t("Writing a reply", "Формирую ответ")
      : t("Thinking", "Думаю"));
  const liveDetail =
    activity?.detail ??
    (streamingReply.trim()
      ? undefined
      : t("Waiting for the model…", "Ожидаю ответ модели…"));
  const showLiveElapsed = state === "thinking";
  const slowResponse = streaming && elapsed >= 12 && !streamingReply.trim();

  useEffect(() => {
    const node = scrollRef.current;
    if (node) node.scrollTop = node.scrollHeight;
  }, [activity, streaming, transcript, liveSources, liveTrace, streamingReply]);

  const refreshSessions = useCallback(async () => {
    setHistoryLoading(true);
    try {
      setSessions(await listChatSessions());
    } catch {
      setSessions([]);
    } finally {
      setHistoryLoading(false);
    }
  }, []);

  useEffect(() => {
    if (historyOpen) void refreshSessions();
  }, [historyOpen, refreshSessions]);

  const addFiles = useCallback(
    async (files: File[]) => {
      if (files.length === 0) return;
      const slots = Math.max(0, MAX_ATTACHMENTS - attachments.length);
      if (slots === 0) {
        onNotice(
          t(
            "You can attach up to {count} files.",
            "Можно прикрепить не больше {count} файлов.",
            { count: MAX_ATTACHMENTS },
          ),
        );
        return;
      }
      const next: ChatAttachmentInput[] = [];
      for (const file of files.slice(0, slots)) {
        if (file.type.startsWith("image/") && file.size > MAX_IMAGE_BYTES) {
          onNotice(
            t(
              "The image is larger than 8 MB — resize it or take a screenshot of the window.",
              "Изображение больше 8 МБ — уменьшите его или сделайте скриншот окна.",
            ),
          );
          continue;
        }
        if (!file.type.startsWith("image/") && file.size > MAX_TEXT_BYTES) {
          onNotice(
            t(
              "Text files larger than 300 KB are not supported.",
              "Текстовый файл больше 300 КБ не поддерживается.",
            ),
          );
          continue;
        }
        const attachment = await readAttachmentFile(file, t);
        if (!attachment) {
          onNotice(
            t('File format "{name}" is not supported.', "Формат файла «{name}» не поддерживается.", {
              name: file.name,
            }),
          );
          continue;
        }
        next.push(attachment);
      }
      if (next.length > 0) setAttachments((current) => [...current, ...next].slice(0, MAX_ATTACHMENTS));
    },
    [attachments.length, onNotice, t],
  );

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!input.trim() && attachments.length === 0) return;
    onSubmit(attachments);
    if (!busy) setAttachments([]);
  };

  const handlePaste = (event: ClipboardEvent<HTMLFormElement>) => {
    const files: File[] = [];
    const items = event.clipboardData?.items;
    if (items) {
      for (const item of Array.from(items)) {
        if (item.kind === "file") {
          const file = item.getAsFile();
          if (file) files.push(file);
        }
      }
    }
    if (files.length > 0) {
      event.preventDefault();
      void addFiles(files);
    }
  };

  const startNewChat = async () => {
    try {
      await newChat();
      setAttachments([]);
      setHistoryOpen(false);
    } catch {
      onNotice(t("Could not start a new chat.", "Не удалось начать новый диалог."));
    }
  };

  const openSession = async (id: string) => {
    try {
      await loadChatSession(id);
      setHistoryOpen(false);
    } catch {
      onNotice(t("Could not load the chat.", "Не удалось загрузить диалог."));
    }
  };

  const removeSession = async (id: string) => {
    try {
      setSessions(await deleteChatSession(id));
    } catch {
      onNotice(t("Could not delete the chat.", "Не удалось удалить диалог."));
    }
  };

  const exportSession = async (id?: string) => {
    try {
      const path = await exportChat(id);
      onNotice(t("Chat saved: {path}", "Диалог сохранён: {path}", { path }));
    } catch (error) {
      onNotice(
        typeof error === "string" && error.trim()
          ? error
          : t("Could not export the chat.", "Не удалось экспортировать диалог."),
      );
    }
  };

  return (
    <div className={`dialogue-view ${hasConversation ? "is-chat" : "is-empty"}`}>
      <div className="dialogue-toolbar">
        <div className="dialogue-toolbar-group">
          <button
            type="button"
            className="toolbar-button"
            onClick={() => setHistoryOpen(true)}
            aria-label={t("Chat history", "История диалогов")}
            title={t("Chat history", "История диалогов")}
          >
            <Icon name="history" className="h-4 w-4" />
            <span>{t("History", "История")}</span>
          </button>
          {(hasConversation || transcript.length > 0) && (
            <button
              type="button"
              className="toolbar-button"
              onClick={() => void startNewChat()}
              aria-label={t("New chat", "Новый чат")}
              title={t("New chat", "Новый чат")}
            >
              <Icon name="plus" className="h-4 w-4" />
              <span>{t("New chat", "Новый чат")}</span>
            </button>
          )}
        </div>
        {hasConversation && (
          <button
            type="button"
            className="toolbar-button"
            onClick={() => void exportSession()}
            title={t(
              "Export conversation as Markdown",
              "Экспортировать переписку в Markdown",
            )}
          >
            <Icon name="download" className="h-4 w-4" />
            <span>{t("Export", "Экспорт")}</span>
          </button>
        )}
      </div>

      <section className="dialogue-hero">
        <div className="orb-parallax">
          <Orb
            state={state}
            levelRef={levelRef}
            suspended={suspended}
            className={hasConversation ? "orb-compact" : "orb-hero"}
          />
        </div>
        <div className="dialogue-hero-copy">
          <h1 className="dialogue-title">{statusLabel[state]}</h1>
          <p className="dialogue-hint">{statusHint[state]}</p>
        </div>
        {!hasConversation && (
          <div className="suggestion-row">
            {suggestions.map((suggestion) => (
              <button
                key={suggestion}
                type="button"
                className="suggestion-chip"
                onClick={() => onInput(suggestion)}
              >
                {suggestion}
              </button>
            ))}
          </div>
        )}
      </section>

      {hasConversation && (
        <div ref={scrollRef} className="dialogue-scroll scrollbar-soft">
          <div className="dialogue-thread">
            {transcript.map((entry, index) => {
              const user = entry.role === "user";
              const system = entry.role === "system";
              return (
                <div
                  key={`${entry.at}-${index}`}
                  className={`message-row ${user ? "is-user" : "is-assistant"}`}
                >
                  {!user && (
                    <span className={`message-orb ${system ? "is-system" : ""}`}>
                      {system ? "!" : <span className="mini-orb is-small" />}
                    </span>
                  )}
                  <div className="message-stack">
                    <div
                      className={`message-bubble ${
                        user
                          ? "message-user"
                          : system
                            ? "message-system"
                            : "message-assistant"
                      }`}
                    >
                      {entry.text}
                      {(entry.attachments?.length ?? 0) > 0 && (
                        <div className="message-attachments">
                          {entry.attachments!.map((name) => (
                            <span key={name} className="attachment-chip is-readonly">
                              <Icon
                                name={/\.(png|jpe?g|webp|gif|bmp)$/i.test(name) ? "image" : "file"}
                                className="h-3.5 w-3.5"
                              />
                              {name}
                            </span>
                          ))}
                        </div>
                      )}
                    </div>
                    {!user && !system && (entry.reasoning?.trim()?.length ?? 0) > 0 && (
                      <ReasoningPanel text={entry.reasoning} />
                    )}
                    {!user &&
                      !system &&
                      ((entry.sources?.length ?? 0) > 0 ||
                        (entry.trace?.length ?? 0) > 0) && (
                        <SearchTracePanel
                          sources={entry.sources}
                          trace={entry.trace}
                        />
                      )}
                    {!user && !system && entry.llm_timing && (
                      <LlmTimingPanel timing={entry.llm_timing} />
                    )}
                  </div>
                </div>
              );
            })}

            {streaming && streamingReply.trim() && (
              <div className="message-row is-assistant">
                <span className="message-orb">
                  <span className="mini-orb is-small" />
                </span>
                <div className="message-stack message-stack-wide">
                  <div className="live-status">
                    <span className="search-spinner" />
                    <span className="activity-label">{liveLabel}</span>
                    {liveDetail && (
                      <span className="activity-detail">{liveDetail}</span>
                    )}
                    {showLiveElapsed && (
                      <span className="activity-elapsed">
                        {t("{count} s", "{count} с", { count: elapsed })}
                      </span>
                    )}
                  </div>
                  <div className="message-bubble message-assistant message-draft">
                    {streamingReply}
                    <span className="draft-caret" aria-hidden="true" />
                  </div>
                  <ReasoningPanel text={liveReasoning} live />
                  <SearchTracePanel
                    sources={liveSources}
                    trace={liveTrace}
                    live
                  />
                </div>
              </div>
            )}

            {streaming && !streamingReply.trim() && (
              <div className="message-row is-assistant">
                <span className="message-orb">
                  <span className="mini-orb is-small" />
                </span>
                <div className="message-stack message-stack-wide">
                  <div className="message-bubble message-assistant message-activity">
                    <span className="search-spinner" />
                    <span className="activity-label">{liveLabel}</span>
                    {liveDetail && (
                      <span className="activity-detail">{liveDetail}</span>
                    )}
                    {showLiveElapsed && (
                      <span className="activity-elapsed">
                        {t("{count} s", "{count} с", { count: elapsed })}
                      </span>
                    )}
                  </div>
                  {slowResponse && (
                    <p className="activity-slow">
                      {t(
                        "The model is taking longer than usual — the request is still running and there are no errors yet.",
                        "Модель отвечает дольше обычного — запрос ещё выполняется, ошибок пока нет.",
                      )}
                    </p>
                  )}
                  <ReasoningPanel text={liveReasoning} live />
                  <SearchTracePanel
                    sources={liveSources}
                    trace={liveTrace}
                    live
                  />
                </div>
              </div>
            )}
          </div>
        </div>
      )}

      <div className="dialogue-composer">
        {attachments.length > 0 && (
          <div className="attachment-row">
            {attachments.map((attachment, index) => (
              <span key={`${attachment.name}-${index}`} className="attachment-chip">
                <Icon
                  name={attachment.kind === "image" ? "image" : "file"}
                  className="h-3.5 w-3.5"
                />
                <span className="attachment-name">{attachment.name}</span>
                <button
                  type="button"
                  className="attachment-remove"
                  aria-label={t("Remove {name}", "Убрать {name}", {
                    name: attachment.name,
                  })}
                  onClick={() =>
                    setAttachments((current) => current.filter((_, i) => i !== index))
                  }
                >
                  <Icon name="close" className="h-3 w-3" />
                </button>
              </span>
            ))}
          </div>
        )}
        <form onSubmit={submit} onPaste={handlePaste} className="dialogue-input">
          <input
            ref={fileInputRef}
            type="file"
            multiple
            className="hidden-file-input"
            accept="image/*,.txt,.md,.json,.csv,.log,.js,.ts,.tsx,.jsx,.rs,.py,.html,.css,.xml,.yml,.yaml,.ini,.cfg,.ps1,.cmd,.bat"
            onChange={(event) => {
              const files = Array.from(event.target.files ?? []);
              event.target.value = "";
              void addFiles(files);
            }}
          />
          <button
            type="button"
            className="mic-button attach-button"
            onClick={() => fileInputRef.current?.click()}
            aria-label={t("Attach a file or image", "Прикрепить файл или изображение")}
            title={t(
              "Attach a file or image (or paste with Ctrl+V)",
              "Прикрепить файл или изображение (или вставьте Ctrl+V)",
            )}
          >
            <Icon name="plus" className="h-[18px] w-[18px]" />
          </button>
          <button
            type="button"
            className={`mic-button ${muted ? "is-muted" : "is-live"}`}
            onClick={onToggleMuted}
            aria-pressed={!muted}
            aria-label={
              muted ? t("Unmute microphone", "Включить микрофон") : t("Pause microphone", "Пауза микрофона")
            }
            title={
              muted ? t("Unmute microphone", "Включить микрофон") : t("Pause microphone", "Пауза микрофона")
            }
          >
            <Icon name={muted ? "micOff" : "mic"} className="h-[18px] w-[18px]" />
          </button>

          <input
            value={input}
            onChange={(event) => onInput(event.target.value)}
            placeholder={
              attachments.length > 0
                ? t(
                    "Add a question about the attachment or send it as is...",
                    "Добавьте вопрос к вложению или отправьте как есть...",
                  )
                : t("Ask a question or just speak...", "Спросите или просто скажите...")
            }
            className="dialogue-input-field"
            aria-label={t("Message", "Сообщение")}
          />

          {busy && (
            <button
              type="button"
              className="input-action stop"
              onClick={onInterrupt}
              aria-label={t("Stop response", "Прервать ответ")}
              title={t("Stop response", "Прервать ответ")}
            >
              <Icon name="stop" className="h-3.5 w-3.5" />
            </button>
          )}

          <button
            type="submit"
            className="input-action send"
            disabled={!input.trim() && attachments.length === 0}
            aria-disabled={busy || undefined}
            aria-label={t("Send", "Отправить")}
            title={
              busy
                ? t("Wait for the response or interrupt it", "Дождитесь ответа или прервите его")
                : t("Send", "Отправить")
            }
          >
            <Icon name="send" className="h-[17px] w-[17px]" />
          </button>
        </form>
        <p className="dialogue-footnote">
          {t(
            "Enter — send · Ctrl+V — paste a screenshot · voice works hands-free",
            "Enter — отправить · Ctrl+V — вставить скриншот · голос работает без нажатий",
          )}
        </p>
      </div>

      {historyOpen && (
        <div className="history-overlay">
          <button
            type="button"
            className="history-backdrop"
            aria-label={t("Close history", "Закрыть историю")}
            onClick={() => setHistoryOpen(false)}
          />
          <aside
            className="history-panel glass-card"
            aria-label={t("Chat history", "История диалогов")}
          >
            <div className="history-head">
              <div>
                <h2 className="card-title">{t("Chat history", "История диалогов")}</h2>
                <p className="card-desc">
                  {t("Saved conversations on this computer", "Сохранённые переписки этого компьютера")}
                </p>
              </div>
              <button
                type="button"
                className="icon-button"
                onClick={() => setHistoryOpen(false)}
                aria-label={t("Close history", "Закрыть историю")}
              >
                <Icon name="close" className="h-4 w-4" />
              </button>
            </div>
            <div className="history-actions">
              <button
                type="button"
                className="btn-primary"
                onClick={() => void startNewChat()}
              >
                <Icon name="plus" className="h-4 w-4" />
                {t("New chat", "Новый чат")}
              </button>
              <button
                type="button"
                className="btn-secondary"
                onClick={() => void exportSession()}
                disabled={transcript.length === 0}
              >
                <Icon name="download" className="h-4 w-4" />
                {t("Export", "Экспорт")}
              </button>
            </div>
            <div className="history-list scrollbar-soft">
              {historyLoading && <p className="history-empty">{t("Loading...", "Загрузка...")}</p>}
              {!historyLoading && sessions.length === 0 && (
                <p className="history-empty">
                  {t(
                    "No saved chats yet. Start a conversation — it will appear here automatically.",
                    "Пока нет сохранённых диалогов. Начните разговор — он появится здесь автоматически.",
                  )}
                </p>
              )}
              {sessions.map((session) => (
                <div key={session.id} className="history-item">
                  <button
                    type="button"
                    className="history-item-main"
                    onClick={() => void openSession(session.id)}
                  >
                    <span className="history-item-title">{session.title}</span>
                    <span className="history-item-meta">
                      {formatSessionTime(session.updated_at, language)} ·{" "}
                      {messageCountLabel(session.message_count, language, t)}
                    </span>
                    {session.preview && (
                      <span className="history-item-preview">{session.preview}</span>
                    )}
                  </button>
                  <div className="history-item-actions">
                    <button
                      type="button"
                      className="icon-button"
                      onClick={() => void exportSession(session.id)}
                      aria-label={t("Export chat", "Экспортировать диалог")}
                      title={t("Export", "Экспортировать")}
                    >
                      <Icon name="download" className="h-4 w-4" />
                    </button>
                    <button
                      type="button"
                      className="icon-button"
                      onClick={() => void removeSession(session.id)}
                      aria-label={t("Delete chat", "Удалить диалог")}
                      title={t("Delete", "Удалить")}
                    >
                      <Icon name="trash" className="h-4 w-4" />
                    </button>
                  </div>
                </div>
              ))}
            </div>
          </aside>
        </div>
      )}
    </div>
  );
}
