import { useEffect, useRef, type FormEvent, type MutableRefObject } from "react";
import { openSource, type AssistantState, type AudioLevel, type SourceLink, type ToolActivity, type TranscriptEntry } from "../lib/ipc";
import { Icon } from "./Icon";
import Orb from "./Orb";

interface DialogueViewProps {
  state: AssistantState;
  transcript: TranscriptEntry[];
  levelRef: MutableRefObject<AudioLevel>;
  streaming: boolean;
  activity: ToolActivity | null;
  suspended: boolean;
  muted: boolean;
  input: string;
  onInput: (value: string) => void;
  onSubmit: () => void;
  onToggleMuted: () => void;
  onInterrupt: () => void;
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

function sourceDomain(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return url;
  }
}

function SourceList({ sources }: { sources: SourceLink[] }) {
  return (
    <div className="source-list">
      <span className="source-list-label">Источники</span>
      {sources.map((source) => (
        <button
          key={source.url}
          type="button"
          className="source-link"
          title={source.url}
          onClick={() => void openSource(source.url).catch(() => {})}
        >
          <span className="source-link-title">{source.title}</span>
          <span className="source-link-domain">{sourceDomain(source.url)}</span>
        </button>
      ))}
    </div>
  );
}

export default function DialogueView({
  state,
  transcript,
  levelRef,
  streaming,
  activity,
  suspended,
  muted,
  input,
  onInput,
  onSubmit,
  onToggleMuted,
  onInterrupt,
}: DialogueViewProps) {
  const scrollRef = useRef<HTMLDivElement>(null);
  const busy = state === "thinking" || state === "speaking";
  const hasConversation = transcript.length > 0 || streaming;

  useEffect(() => {
    const node = scrollRef.current;
    if (node) node.scrollTop = node.scrollHeight;
  }, [activity, streaming, transcript]);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!input.trim()) return;
    onSubmit();
  };

  return (
    <div className={`dialogue-view ${hasConversation ? "is-chat" : "is-empty"}`}>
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
                    </div>
                    {!user && !system && (entry.sources?.length ?? 0) > 0 && (
                      <SourceList sources={entry.sources!} />
                    )}
                  </div>
                </div>
              );
            })}

            {streaming && (
              <div className="message-row is-assistant">
                <span className="message-orb">
                  <span className="mini-orb is-small" />
                </span>
                <div className="message-bubble message-assistant message-activity">
                  {activity ? (
                    <>
                      <span className="search-spinner" />
                      <span className="activity-label">{activity.label}</span>
                      {activity.detail && (
                        <span className="activity-detail">{activity.detail}</span>
                      )}
                    </>
                  ) : (
                    <>
                      <span className="typing-dot" />
                      <span className="typing-dot [animation-delay:120ms]" />
                      <span className="typing-dot [animation-delay:240ms]" />
                    </>
                  )}
                </div>
              </div>
            )}
          </div>
        </div>
      )}

      <div className="dialogue-composer">
        <form onSubmit={submit} className="dialogue-input">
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
            placeholder="Спросите или просто скажите..."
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
            disabled={!input.trim()}
            aria-label="Отправить"
            title="Отправить"
          >
            <Icon name="send" className="h-[17px] w-[17px]" />
          </button>
        </form>
        <p className="dialogue-footnote">
          Enter — отправить · голос работает без нажатий
        </p>
      </div>
    </div>
  );
}
