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
    <div className="flex h-full min-h-0 flex-col">
      <section className="relative flex shrink-0 flex-col items-center pt-2 pb-5">
        <Orb
          state={state}
          levelRef={levelRef}
          suspended={suspended}
          className="h-[188px] w-[188px]"
        />
        <h1 className="mt-2 text-[19px] font-medium tracking-[0.01em] text-slate-100">
          {statusLabel[state]}
        </h1>
        <p className="mt-1.5 text-[11.5px] text-slate-500">{statusHint[state]}</p>
      </section>

      <div
        ref={scrollRef}
        className="scrollbar-soft min-h-0 flex-1 overflow-y-auto px-4 pb-5"
      >
        <div className="mx-auto flex w-full max-w-[660px] flex-col gap-4">
          {transcript.length === 0 && !streaming && (
            <div className="flex flex-col items-center gap-4 py-8 text-center">
              <p className="max-w-[360px] text-[12px] leading-relaxed text-slate-500">
                Здесь появится ваш разговор. Можно говорить голосом или писать — как удобнее.
              </p>
              <div className="flex flex-wrap justify-center gap-2">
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
            </div>
          )}

          {transcript.map((entry, index) => {
            const user = entry.role === "user";
            const system = entry.role === "system";
            return (
              <div
                key={`${entry.at}-${index}`}
                className={`flex ${user ? "justify-end" : "justify-start"}`}
              >
                {!user && (
                  <span className={`message-orb ${system ? "is-system" : ""}`}>
                    {system ? "!" : <span className="mini-orb is-small" />}
                  </span>
                )}
                <div className="flex max-w-[82%] flex-col items-start gap-2">
                  <div
                    className={`rounded-[20px] px-4 py-3 text-[12.5px] leading-relaxed ${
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
            <div className="flex justify-start">
              <span className="message-orb">
                <span className="mini-orb is-small" />
              </span>
              <div className="message-assistant flex min-w-0 max-w-[82%] items-center gap-2 overflow-hidden rounded-[20px] px-4 py-3.5">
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

      <div className="shrink-0 px-4 pb-4">
        <form onSubmit={submit} className="dialogue-input mx-auto max-w-[680px]">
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
            className="min-w-0 flex-1 bg-transparent px-1 text-[12.5px] text-slate-100 outline-none placeholder:text-slate-600"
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
        <p className="mx-auto mt-2 max-w-[680px] text-center text-[9.5px] text-slate-600">
          Enter — отправить · голос работает без нажатий
        </p>
      </div>
    </div>
  );
}
