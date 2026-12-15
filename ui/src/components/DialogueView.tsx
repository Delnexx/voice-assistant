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

const statusLabel: Record<AssistantState, string> = {
  idle: "Готов помочь",
  listening: "Слушаю вас...",
  thinking: "Думаю...",
  speaking: "Отвечаю...",
  muted: "Микрофон на паузе",
};

const statusHint: Record<AssistantState, string> = {
  idle: "Скажите «Джарвис» или напишите сообщение",
  listening: "Говорите — я рядом",
  thinking: "Собираю ответ",
  speaking: "Можно перебить голосом",
  muted: "Нажмите на микрофон, чтобы продолжить",
};

const suggestions = ["Что ты умеешь?", "Какая сегодня погода?", "Включи спокойную музыку"];
const MAX_ATTACHMENTS = 4;
const MAX_IMAGE_BYTES = 8 * 1024 * 1024;
const MAX_TEXT_BYTES = 300 * 1024;

function formatTimingMs(ms: number): string {
  if (!Number.isFinite(ms) || ms <= 0) return "0 мс";
  if (ms < 1000) return `${Math.round(ms)} мс`;
  const seconds = ms / 1000;
  return `${(seconds < 10 ? seconds.toFixed(2) : seconds.toFixed(1)).replace(".", ",")} с`;
}

function llmToolLabel(name: string): string {
  const clean = name.replace(/^mcp__/, "").replace(/^spotify__/, "Spotify: ");
  switch (name) {
    case "open_url":
      return "Открытие ссылок";
    case "fetch_page":
      return "Чтение страниц";
    case "web_search":
      return "Поиск в интернете";
    case "open_app":
      return "Запуск приложений";
    case "get_weather":
      return "Погода";
    case "get_time":
      return "Время";
    case "system_info":
      return "Информация о ПК";
    case "read_file":
      return "Чтение файлов";
    case "list_dir":
      return "Просмотр папок";
    case "see_screen":
      return "Анализ экрана";
    default:
      return clean || name;
  }
}

function LlmTimingPanel({ timing }: { timing?: LlmTiming }) {
  const rounds = timing?.rounds ?? [];
  if (!timing || rounds.length === 0) return null;
  return (
    <details className="answer-llm-timing" open>
      <summary>
        Тайминги модели: {formatTimingMs(timing.total_ms)}
        {timing.tools_ms > 0
          ? ` · инструменты ${formatTimingMs(timing.tools_ms)}`
          : ""}
      </summary>
      <div className="llm-timing-summary">
        <span>
          Модель: <strong>{formatTimingMs(timing.total_ms)}</strong>
        </span>
        {timing.tools_ms > 0 && (
          <span>
            Инструменты: <strong>{formatTimingMs(timing.tools_ms)}</strong>
          </span>
        )}
      </div>
      <ol className="llm-timing-rounds">
        {rounds.map((round) => (
          <li key={`round-${round.round}`} className="llm-timing-round">
            <div className="llm-timing-round-head">
              <span className="llm-timing-round-title">Раунд {round.round}</span>
              <span className="llm-timing-chip">
                ожидание {formatTimingMs(round.wait_ms)}
              </span>
              <span className="llm-timing-chip">
                генерация {formatTimingMs(round.generation_ms)}
              </span>
              <span className="llm-timing-chip is-total">
                всего {formatTimingMs(round.total_ms)}
              </span>
              {round.first_sentence_ms != null && (
                <span className="llm-timing-chip">
                  первая фраза {formatTimingMs(round.first_sentence_ms)}
                </span>
              )}
            </div>
            {(round.tools?.length ?? 0) > 0 && (
              <ul className="llm-timing-tools">
                {round.tools!.map((tool, index) => (
                  <li key={`${tool.name}-${index}`}>
                    <span>{llmToolLabel(tool.name)}</span>
                    <span>{formatTimingMs(tool.duration_ms)}</span>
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

function formatSessionTime(ts: number): string {
  try {
    return new Date(ts).toLocaleString("ru-RU", {
      day: "2-digit",
      month: "short",
      hour: "2-digit",
      minute: "2-digit",
    });
  } catch {
    return "";
  }
}

function readAttachmentFile(file: File): Promise<ChatAttachmentInput | null> {
  const name =
    file.name?.trim() || (file.type.startsWith("image/") ? "Скриншот.png" : "Файл");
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
  const value = (text ?? "").trim();
  if (!value) return null;
  return (
    <details className={`answer-reasoning${live ? " is-live" : ""}`} open>
      <summary>{live ? "Размышляю…" : "Размышления"}</summary>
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
  const steps = trace ?? [];
  if (sources.length === 0 && steps.length === 0) return null;
  return (
    <details className={live ? "search-live" : "answer-search"} open>
      <summary>
        {sources.length > 0
          ? live
            ? "Ход поиска"
            : "Поиск и источники"
          : "Ход ответа"}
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
  const scrollRef = useRef<HTMLDivElement>(null);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const busy = state === "thinking" || state === "speaking";
  const hasConversation = transcript.length > 0 || streaming;
  const [attachments, setAttachments] = useState<ChatAttachmentInput[]>([]);
  const [historyOpen, setHistoryOpen] = useState(false);
  const [sessions, setSessions] = useState<ChatSessionSummary[]>([]);
  const [historyLoading, setHistoryLoading] = useState(false);
  const [elapsed, setElapsed] = useState(0);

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
    activity?.label ?? (streamingReply.trim() ? "Формирую ответ" : "Думаю");
  const liveDetail =
    activity?.detail ??
    (streamingReply.trim() ? undefined : "Ожидаю ответ модели…");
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
        onNotice(`Можно прикрепить не больше ${MAX_ATTACHMENTS} файлов.`);
        return;
      }
      const next: ChatAttachmentInput[] = [];
      for (const file of files.slice(0, slots)) {
        if (file.type.startsWith("image/") && file.size > MAX_IMAGE_BYTES) {
          onNotice("Изображение больше 8 МБ — уменьшите его или сделайте скриншот окна.");
          continue;
        }
        if (!file.type.startsWith("image/") && file.size > MAX_TEXT_BYTES) {
          onNotice("Текстовый файл больше 300 КБ не поддерживается.");
          continue;
        }
        const attachment = await readAttachmentFile(file);
        if (!attachment) {
          onNotice(`Формат файла «${file.name}» не поддерживается.`);
          continue;
        }
        next.push(attachment);
      }
      if (next.length > 0) setAttachments((current) => [...current, ...next].slice(0, MAX_ATTACHMENTS));
    },
    [attachments.length, onNotice],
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
      onNotice("Не удалось начать новый диалог.");
    }
  };

  const openSession = async (id: string) => {
    try {
      await loadChatSession(id);
      setHistoryOpen(false);
    } catch {
      onNotice("Не удалось загрузить диалог.");
    }
  };

  const removeSession = async (id: string) => {
    try {
      setSessions(await deleteChatSession(id));
    } catch {
      onNotice("Не удалось удалить диалог.");
    }
  };

  const exportSession = async (id?: string) => {
    try {
      const path = await exportChat(id);
      onNotice(`Диалог сохранён: ${path}`);
    } catch (error) {
      onNotice(
        typeof error === "string" && error.trim()
          ? error
          : "Не удалось экспортировать диалог.",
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
            aria-label="История диалогов"
            title="История диалогов"
          >
            <Icon name="history" className="h-4 w-4" />
            <span>История</span>
          </button>
          {(hasConversation || transcript.length > 0) && (
            <button
              type="button"
              className="toolbar-button"
              onClick={() => void startNewChat()}
              aria-label="Новый чат"
              title="Новый чат"
            >
              <Icon name="plus" className="h-4 w-4" />
              <span>Новый чат</span>
            </button>
          )}
        </div>
        {hasConversation && (
          <button
            type="button"
            className="toolbar-button"
            onClick={() => void exportSession()}
            title="Экспортировать переписку в Markdown"
          >
            <Icon name="download" className="h-4 w-4" />
            <span>Экспорт</span>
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
                      <span className="activity-elapsed">{elapsed} с</span>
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
                      <span className="activity-elapsed">{elapsed} с</span>
                    )}
                  </div>
                  {slowResponse && (
                    <p className="activity-slow">
                      Модель отвечает дольше обычного — запрос ещё выполняется, ошибок
                      пока нет.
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
                  aria-label={`Убрать ${attachment.name}`}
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
            aria-label="Прикрепить файл или изображение"
            title="Прикрепить файл или изображение (или вставьте Ctrl+V)"
          >
            <Icon name="plus" className="h-[18px] w-[18px]" />
          </button>
          <button
            type="button"
            className={`mic-button ${muted ? "is-muted" : "is-live"}`}
            onClick={onToggleMuted}
            aria-pressed={!muted}
            aria-label={muted ? "Включить микрофон" : "Пауза микрофона"}
            title={muted ? "Включить микрофон" : "Пауза микрофона"}
          >
            <Icon name={muted ? "micOff" : "mic"} className="h-[18px] w-[18px]" />
          </button>

          <input
            value={input}
            onChange={(event) => onInput(event.target.value)}
            placeholder={
              attachments.length > 0
                ? "Добавьте вопрос к вложению или отправьте как есть..."
                : "Спросите или просто скажите..."
            }
            className="dialogue-input-field"
            aria-label="Сообщение"
          />

          {busy && (
            <button
              type="button"
              className="input-action stop"
              onClick={onInterrupt}
              aria-label="Прервать ответ"
              title="Прервать ответ"
            >
              <Icon name="stop" className="h-3.5 w-3.5" />
            </button>
          )}

          <button
            type="submit"
            className="input-action send"
            disabled={!input.trim() && attachments.length === 0}
            aria-disabled={busy || undefined}
            aria-label="Отправить"
            title={busy ? "Дождитесь ответа или прервите его" : "Отправить"}
          >
            <Icon name="send" className="h-[17px] w-[17px]" />
          </button>
        </form>
        <p className="dialogue-footnote">
          Enter — отправить · Ctrl+V — вставить скриншот · голос работает без нажатий
        </p>
      </div>

      {historyOpen && (
        <div className="history-overlay">
          <button
            type="button"
            className="history-backdrop"
            aria-label="Закрыть историю"
            onClick={() => setHistoryOpen(false)}
          />
          <aside className="history-panel glass-card" aria-label="История диалогов">
            <div className="history-head">
              <div>
                <h2 className="card-title">История диалогов</h2>
                <p className="card-desc">Сохранённые переписки этого компьютера</p>
              </div>
              <button
                type="button"
                className="icon-button"
                onClick={() => setHistoryOpen(false)}
                aria-label="Закрыть историю"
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
                Новый чат
              </button>
              <button
                type="button"
                className="btn-secondary"
                onClick={() => void exportSession()}
                disabled={transcript.length === 0}
              >
                <Icon name="download" className="h-4 w-4" />
                Экспорт
              </button>
            </div>
            <div className="history-list scrollbar-soft">
              {historyLoading && <p className="history-empty">Загрузка...</p>}
              {!historyLoading && sessions.length === 0 && (
                <p className="history-empty">
                  Пока нет сохранённых диалогов. Начните разговор — он появится здесь
                  автоматически.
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
                      {formatSessionTime(session.updated_at)} · {session.message_count} сообщ.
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
                      aria-label="Экспортировать диалог"
                      title="Экспортировать"
                    >
                      <Icon name="download" className="h-4 w-4" />
                    </button>
                    <button
                      type="button"
                      className="icon-button"
                      onClick={() => void removeSession(session.id)}
                      aria-label="Удалить диалог"
                      title="Удалить"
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
