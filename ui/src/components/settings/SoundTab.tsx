import { useEffect, useRef, useState, type CSSProperties } from "react";
import {
  listAudioInputs,
  listenEngine,
  type AudioLevel,
  type AudioOutput,
  type BargeMode,
  type IslandMode,
  type JarvisSettings,
} from "../../lib/ipc";
import { HotkeyCapture } from "../HotkeyCapture";
import { Icon } from "../Icon";
import { SegmentedControl } from "../SegmentedControl";
import { VolumeSlider } from "../VolumeSlider";

const islandOptions: { id: IslandMode; title: string; hint: string }[] = [
  { id: "always", title: "Всегда", hint: "Островок остаётся на экране" },
  {
    id: "active",
    title: "При разговоре",
    hint: "Появляется, когда JARVIS слушает или отвечает",
  },
  { id: "hidden", title: "Скрыт", hint: "Вернуть можно из меню в трее" },
];

const activationOptions = [
  { value: "wake" as const, label: "Ключевое слово" },
  { value: "push_to_talk" as const, label: "Push-to-talk" },
];

const INPUT_LEVEL_REFERENCE = 0.12;

export default function SoundTab({
  settings,
  outputs,
  selectedOutput,
  outputVolume,
  ttsVolume,
  onSave,
  onSelectOutput,
  onOutputVolume,
  onTtsVolume,
}: {
  settings: JarvisSettings;
  outputs: AudioOutput[];
  selectedOutput: string;
  outputVolume: number;
  ttsVolume: number;
  onSave: (settings: JarvisSettings) => Promise<void>;
  onSelectOutput: (id: string) => void;
  onOutputVolume: (value: number) => void;
  onTtsVolume: (value: number) => void;
}) {
  const [inputDevices, setInputDevices] = useState<string[]>([]);
  const [vadDraft, setVadDraft] = useState(settings.input.vad_threshold);
  const [speedDraft, setSpeedDraft] = useState(settings.tts.speed);
  const [wakeWordsDraft, setWakeWordsDraft] = useState(settings.input.wake_words);
  const meterFillRef = useRef<HTMLDivElement>(null);
  const levelRef = useRef<AudioLevel>({ input: 0, output: 0 });

  useEffect(() => {
    setVadDraft(settings.input.vad_threshold);
    setSpeedDraft(settings.tts.speed);
    setWakeWordsDraft(settings.input.wake_words);
  }, [
    settings.input.vad_threshold,
    settings.input.wake_words,
    settings.tts.speed,
  ]);

  useEffect(() => {
    let active = true;
    void listAudioInputs()
      .then((devices) => {
        if (active) setInputDevices(devices);
      })
      .catch(() => {});
    return () => {
      active = false;
    };
  }, []);

  useEffect(() => {
    let active = true;
    let unlisten = () => {};
    void listenEngine((event) => {
      if (!active || event.type !== "audio_level") return;
      const data = event.data as Partial<AudioLevel>;
      const input = Math.max(0, Math.min(1, data.input ?? 0));
      levelRef.current = {
        input,
        output: Math.max(0, Math.min(1, data.output ?? 0)),
      };
      if (meterFillRef.current) {
        meterFillRef.current.style.transform = `scaleX(${input.toFixed(3)})`;
      }
    })
      .then((stop) => {
        if (active) unlisten = stop;
        else stop();
      })
      .catch(() => {});
    return () => {
      active = false;
      unlisten();
    };
  }, []);

  const save = (partial: Partial<JarvisSettings>) => {
    void onSave({ ...settings, ...partial });
  };
  const saveInput = (partial: Partial<JarvisSettings["input"]>) => {
    save({ input: { ...settings.input, ...partial } });
  };
  const saveTts = (partial: Partial<JarvisSettings["tts"]>) => {
    save({ tts: { ...settings.tts, ...partial } });
  };

  const commitVad = () => {
    const clamped = Math.max(0.001, Math.min(0.05, Number(vadDraft)));
    if (Math.abs(clamped - settings.input.vad_threshold) > 0.0004) {
      saveInput({ vad_threshold: Number(clamped.toFixed(3)) });
    }
  };
  const commitSpeed = () => {
    const clamped = Math.max(0.8, Math.min(1.5, Number(speedDraft)));
    if (Math.abs(clamped - settings.tts.speed) > 0.005) {
      saveTts({ speed: Number(clamped.toFixed(2)) });
    }
  };
  const commitWakeWords = () => {
    const value = wakeWordsDraft.trim();
    if (value && value !== settings.input.wake_words) {
      saveInput({ wake_words: value });
    } else if (!value) {
      setWakeWordsDraft(settings.input.wake_words);
    }
  };

  const vadPercent = ((vadDraft - 0.001) / (0.05 - 0.001)) * 100;
  const speedPercent = ((speedDraft - 0.8) / (1.5 - 0.8)) * 100;
  const thresholdLeft = `${Math.min(100, Math.max(0, (vadDraft / INPUT_LEVEL_REFERENCE) * 100))}%`;

  return (
    <div className="settings-stack">
      <div className="grid gap-4 lg:grid-cols-2">
        <section className="glass-card">
          <div className="card-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="mic" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">Микрофон</h2>
                <p className="card-desc">Устройство ввода, чувствительность и очистка звука</p>
              </div>
            </div>
          </div>

          <div className="sound-form">
            <label className="field">
              <span className="field-label">Устройство ввода</span>
              <select
                className="field-input"
                value={settings.input.input_device ?? ""}
                onChange={(event) =>
                  saveInput({ input_device: event.target.value || null })
                }
              >
                <option value="">Система по умолчанию</option>
                {inputDevices.map((device) => (
                  <option key={device} value={device}>
                    {device}
                  </option>
                ))}
                {settings.input.input_device &&
                  !inputDevices.includes(settings.input.input_device) && (
                    <option value={settings.input.input_device}>
                      {settings.input.input_device}
                    </option>
                  )}
              </select>
              <span className="field-hint">
                Смена микрофона перезапускает слушатель без перезагрузки приложения.
              </span>
            </label>

            <div className="mic-test">
              <div className="mic-test-head">
                <span className="field-label">Проверка микрофона</span>
                <span className="field-hint">говорите — полоса должна двигаться</span>
              </div>
              <div className="mic-meter" aria-hidden="true">
                <div className="mic-meter-fill" ref={meterFillRef} />
                <span
                  className="mic-meter-threshold"
                  style={{ left: thresholdLeft }}
                  title="Порог срабатывания VAD"
                />
              </div>
            </div>

            <label className="field">
              <span className="range-label">
                <span className="field-label">Порог срабатывания голоса (VAD)</span>
                <span className="range-value">{Number(vadDraft).toFixed(3)}</span>
              </span>
              <input
                type="range"
                min={0.001}
                max={0.05}
                step={0.001}
                value={vadDraft}
                onChange={(event) => setVadDraft(Number(event.target.value))}
                onPointerUp={commitVad}
                onTouchEnd={commitVad}
                onKeyUp={commitVad}
                onBlur={commitVad}
                className="volume-slider"
                style={{ "--value": `${vadPercent}%` } as CSSProperties}
              />
              <span className="field-hint">
                Ниже — чувствительнее к тихой речи, выше — меньше реакции на шум.
              </span>
            </label>

            <div className="toggle-list">
              <div className="toggle-row">
                <div className="toggle-row-copy">
                  <span className="toggle-row-title">Подавление эха (AEC)</span>
                  <span className="field-hint">
                    JARVIS не слышит сам себя из колонок во время ответа.
                  </span>
                </div>
                <button
                  type="button"
                  role="switch"
                  aria-checked={settings.input.echo_cancellation}
                  aria-label="Подавление эха"
                  className={`service-switch ${
                    settings.input.echo_cancellation ? "is-on" : ""
                  }`}
                  onClick={() =>
                    saveInput({ echo_cancellation: !settings.input.echo_cancellation })
                  }
                >
                  <span />
                </button>
              </div>
              <div className="toggle-row">
                <div className="toggle-row-copy">
                  <span className="toggle-row-title">Шумоподавление</span>
                  <span className="field-hint">
                    Убирает фоновый гул и шум вентиляторов с микрофона.
                  </span>
                </div>
                <button
                  type="button"
                  role="switch"
                  aria-checked={settings.input.noise_suppression}
                  aria-label="Шумоподавление"
                  className={`service-switch ${
                    settings.input.noise_suppression ? "is-on" : ""
                  }`}
                  onClick={() =>
                    saveInput({ noise_suppression: !settings.input.noise_suppression })
                  }
                >
                  <span />
                </button>
              </div>
            </div>
          </div>
        </section>

        <section className="glass-card">
          <div className="card-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="spark" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">Активация и скорость речи</h2>
                <p className="card-desc">Как JARVIS понимает, что вы обращаетесь к нему</p>
              </div>
            </div>
            <SegmentedControl
              wide
              value={settings.input.activation_mode}
              options={activationOptions}
              ariaLabel="Способ активации"
              onChange={(mode) => saveInput({ activation_mode: mode })}
            />
          </div>

          <div className="sound-form">
            {settings.input.activation_mode === "wake" ? (
              <label className="field">
                <span className="field-label">Ключевые слова</span>
                <input
                  className="field-input"
                  value={wakeWordsDraft}
                  onChange={(event) => setWakeWordsDraft(event.target.value)}
                  onBlur={commitWakeWords}
                  onKeyDown={(event) => {
                    if (event.key === "Enter") commitWakeWords();
                  }}
                  placeholder="джарвис, jarvis"
                />
                <span className="field-hint">
                  Через запятую. После слова-активатора JARVIS слушает команду до паузы.
                </span>
              </label>
            ) : (
              <div className="field">
                <span className="field-label">Клавиша Push-to-talk</span>
                <HotkeyCapture
                  value={settings.input.push_to_talk_key}
                  allowSingleKey
                  onChange={(combo) => saveInput({ push_to_talk_key: combo })}
                />
                <span className="field-hint">
                  Нажмите клавишу (например F8) и говорите. Основная горячая клавиша окна
                  остаётся отдельной.
                </span>
              </div>
            )}

            <label className="field">
              <span className="range-label">
                <span className="field-label">Скорость ответа</span>
                <span className="range-value">{Number(speedDraft).toFixed(2)}×</span>
              </span>
              <input
                type="range"
                min={0.8}
                max={1.5}
                step={0.05}
                value={speedDraft}
                onChange={(event) => setSpeedDraft(Number(event.target.value))}
                onPointerUp={commitSpeed}
                onTouchEnd={commitSpeed}
                onKeyUp={commitSpeed}
                onBlur={commitSpeed}
                className="volume-slider"
                style={{ "--value": `${speedPercent}%` } as CSSProperties}
              />
              <span className="field-hint">
                От 0.8× (спокойнее) до 1.5× (бодрее). Применяется к Supertonic и Piper.
              </span>
            </label>

            <div className="info-note">
              <Icon name="spark" className="h-4 w-4" />
              <p>
                В режиме Push-to-talk постоянное прослушивание выключено — JARVIS
                начинает слушать только после нажатия клавиши.
              </p>
            </div>
          </div>
        </section>
      </div>

      <div className="grid gap-4 lg:grid-cols-2">
        <section className="glass-card">
          <div className="card-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="speaker" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">Колонки</h2>
                <p className="card-desc">Куда выводить звук</p>
              </div>
            </div>
          </div>

          <div className="scrollbar-soft max-h-[220px] space-y-1 overflow-y-auto pr-1">
            {outputs.length === 0 && (
              <p className="empty-inline">Устройства вывода не найдены</p>
            )}
            {outputs.map((output) => {
              const selected = output.id === selectedOutput;
              return (
                <button
                  key={output.id}
                  type="button"
                  className={`device-row ${selected ? "is-selected" : ""}`}
                  onClick={() => onSelectOutput(output.id)}
                >
                  <span className="min-w-0 flex-1 text-left">
                    <span className="block truncate text-[13px] text-[#f3f4f6]">
                      {output.name}
                    </span>
                    <span className="mt-0.5 block truncate text-[11px] text-[#9ca3af]">
                      {output.adapter || "Системное устройство"}
                    </span>
                  </span>
                  {selected && <Icon name="check" className="h-4 w-4 text-[#8be9ff]" />}
                </button>
              );
            })}
          </div>

          <div className="mt-5 border-t border-white/[0.08] pt-4">
            <VolumeSlider
              label="Громкость вывода"
              value={outputVolume}
              onChange={onOutputVolume}
              disabled={outputs.length === 0}
            />
          </div>
        </section>

        <section className="glass-card">
          <div className="card-head">
            <div className="card-head-title">
              <span className="section-icon">
                <Icon name="volume" className="h-[18px] w-[18px]" />
              </span>
              <div>
                <h2 className="card-title">Голос JARVIS</h2>
                <p className="card-desc">Громкость ответов вслух</p>
              </div>
            </div>
          </div>
          <VolumeSlider
            label="Громкость Джарвиса"
            value={ttsVolume}
            onChange={onTtsVolume}
          />
          <div className="info-note mt-5">
            <Icon name="volume" className="h-4 w-4" />
            <p>
              Громкость можно менять в любой момент — даже во время ответа. Просто скажите
              «громкость Джарвиса пятьдесят».
            </p>
          </div>
        </section>
      </div>

      <section className="glass-card">
        <div className="card-head">
          <div className="card-head-title">
            <span className="section-icon">
              <Icon name="dialogue" className="h-[18px] w-[18px]" />
            </span>
            <div>
              <h2 className="card-title">Как разговаривать</h2>
              <p className="card-desc">Выберите удобный ритм</p>
            </div>
          </div>
        </div>

        <div className="grid gap-2.5 md:grid-cols-2">
          {(
            [
              {
                id: "classic" as BargeMode,
                title: "Обычный",
                hint: "JARVIS ждёт слово «Джарвис», затем слушает команду",
              },
              {
                id: "live" as BargeMode,
                title: "Живой диалог",
                hint: "Можно перебивать JARVIS и говорить без паузы на пробуждение",
              },
            ] as const
          ).map((option) => (
            <button
              key={option.id}
              type="button"
              className={`choice-card ${settings.barge_mode === option.id ? "is-selected" : ""}`}
              onClick={() => save({ barge_mode: option.id })}
            >
              <span className="choice-dot" />
              <span className="min-w-0 flex-1 text-left">
                <span className="block text-[13px] text-[#f3f4f6]">{option.title}</span>
                <span className="mt-1 block text-[12px] leading-relaxed text-[#9ca3af]">
                  {option.hint}
                </span>
              </span>
            </button>
          ))}
        </div>
      </section>

      <section className="glass-card">
        <div className="card-head">
          <div className="card-head-title">
            <span className="section-icon">
              <Icon name="spark" className="h-[18px] w-[18px]" />
            </span>
            <div>
              <h2 className="card-title">Островок</h2>
              <p className="card-desc">Когда показывать компактную панель</p>
            </div>
          </div>
        </div>

        <div className="grid gap-2.5 md:grid-cols-3">
          {islandOptions.map((option) => (
            <button
              key={option.id}
              type="button"
              className={`choice-card ${
                settings.island_mode === option.id ? "is-selected" : ""
              }`}
              onClick={() => save({ island_mode: option.id })}
            >
              <span className="choice-dot" />
              <span className="min-w-0 flex-1 text-left">
                <span className="block text-[13px] text-[#f3f4f6]">{option.title}</span>
                <span className="mt-1 block text-[12px] leading-relaxed text-[#9ca3af]">
                  {option.hint}
                </span>
              </span>
            </button>
          ))}
        </div>
      </section>
    </div>
  );
}
