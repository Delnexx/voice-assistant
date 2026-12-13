import type { AudioOutput, BargeMode, IslandMode } from "../lib/ipc";
import { Icon } from "./Icon";
import PageHeader from "./PageHeader";
import { VolumeSlider } from "./VolumeSlider";

interface SoundViewProps {
  outputs: AudioOutput[];
  selectedOutput: string;
  outputVolume: number;
  ttsVolume: number;
  mode: BargeMode;
  islandMode: IslandMode;
  notice?: string;
  onSelectOutput: (id: string) => void;
  onOutputVolume: (value: number) => void;
  onTtsVolume: (value: number) => void;
  onMode: (mode: BargeMode) => void;
  onIslandMode: (mode: IslandMode) => void;
}

const islandOptions: { id: IslandMode; title: string; hint: string }[] = [
  { id: "always", title: "Всегда", hint: "Островок остаётся на экране" },
  { id: "active", title: "Только при разговоре", hint: "Появляется, когда JARVIS слушает или отвечает" },
  { id: "hidden", title: "Скрыт", hint: "Показывать только из меню в трее" },
];

export default function SoundView({
  outputs,
  selectedOutput,
  outputVolume,
  ttsVolume,
  mode,
  islandMode,
  notice,
  onSelectOutput,
  onOutputVolume,
  onTtsVolume,
  onMode,
  onIslandMode,
}: SoundViewProps) {
  return (
    <div className="scrollbar-soft h-full overflow-y-auto px-7 py-6">
      <div className="mx-auto max-w-[840px]">
        <PageHeader
          title="Звук и речь"
          description="Настройте, откуда звучит JARVIS и как вы хотите с ним разговаривать."
        />

        {notice && <div className="notice-banner mb-4">{notice}</div>}

        <div className="grid gap-4 lg:grid-cols-2">
          <section className="glass-card p-5">
            <div className="mb-4 flex items-center gap-2.5">
              <span className="section-icon">
                <Icon name="speaker" className="h-[17px] w-[17px]" />
              </span>
              <div>
                <h2 className="text-[13px] font-medium text-slate-100">Колонки</h2>
                <p className="text-[10.5px] text-slate-500">Куда выводить звук</p>
              </div>
            </div>

            <div className="scrollbar-soft max-h-[210px] space-y-1 overflow-y-auto pr-1">
              {outputs.length === 0 && (
                <p className="rounded-xl border border-white/[0.05] bg-white/[0.02] px-3 py-3 text-[11px] text-slate-500">
                  Устройства вывода не найдены
                </p>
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
                      <span className="block truncate text-[12px] text-slate-200">
                        {output.name}
                      </span>
                      <span className="mt-0.5 block truncate text-[9.5px] text-slate-500">
                        {output.adapter || "Системное устройство"}
                      </span>
                    </span>
                    {selected && <Icon name="check" className="h-4 w-4 text-cyan-200" />}
                  </button>
                );
              })}
            </div>

            <div className="mt-5 border-t border-white/[0.06] pt-4">
              <VolumeSlider
                label="Громкость вывода"
                value={outputVolume}
                onChange={onOutputVolume}
                disabled={outputs.length === 0}
              />
            </div>
          </section>

          <section className="glass-card p-5">
            <div className="mb-4 flex items-center gap-2.5">
              <span className="section-icon">
                <Icon name="volume" className="h-[17px] w-[17px]" />
              </span>
              <div>
                <h2 className="text-[13px] font-medium text-slate-100">Голос JARVIS</h2>
                <p className="text-[10.5px] text-slate-500">Громкость ответов вслух</p>
              </div>
            </div>
            <VolumeSlider label="Громкость Джарвиса" value={ttsVolume} onChange={onTtsVolume} />
            <div className="mt-5 rounded-2xl border border-cyan-200/[0.08] bg-cyan-300/[0.035] px-4 py-3">
              <p className="text-[10.5px] leading-relaxed text-slate-400">
                Голос можно менять в любой момент — даже во время ответа. Просто скажите
                «громкость Джарвиса пятьдесят».
              </p>
            </div>
          </section>
        </div>

        <section className="glass-card mt-4 p-5">
          <div className="mb-4 flex items-center gap-2.5">
            <span className="section-icon">
              <Icon name="spark" className="h-[17px] w-[17px]" />
            </span>
            <div>
              <h2 className="text-[13px] font-medium text-slate-100">Как разговаривать</h2>
              <p className="text-[10.5px] text-slate-500">Выберите удобный ритм</p>
            </div>
          </div>

          <div className="grid gap-2.5 md:grid-cols-2">
            <button
              type="button"
              className={`choice-card ${mode === "classic" ? "is-selected" : ""}`}
              onClick={() => onMode("classic")}
            >
              <span className="choice-dot" />
              <span className="min-w-0 flex-1 text-left">
                <span className="block text-[12px] text-slate-100">Обычный</span>
                <span className="mt-1 block text-[10.5px] leading-relaxed text-slate-500">
                  JARVIS ждёт слово «Джарвис», затем слушает команду
                </span>
              </span>
            </button>
            <button
              type="button"
              className={`choice-card ${mode === "live" ? "is-selected" : ""}`}
              onClick={() => onMode("live")}
            >
              <span className="choice-dot" />
              <span className="min-w-0 flex-1 text-left">
                <span className="block text-[12px] text-slate-100">Живой диалог</span>
                <span className="mt-1 block text-[10.5px] leading-relaxed text-slate-500">
                  Можно перебивать JARVIS и говорить без паузы на пробуждение
                </span>
              </span>
            </button>
          </div>
        </section>

        <section className="glass-card mt-4 p-5">
          <div className="mb-4 flex items-center gap-2.5">
            <span className="section-icon">
              <Icon name="spark" className="h-[17px] w-[17px]" />
            </span>
            <div>
              <h2 className="text-[13px] font-medium text-slate-100">Островок</h2>
              <p className="text-[10.5px] text-slate-500">Когда показывать компактную панель</p>
            </div>
          </div>

          <div className="grid gap-2.5 md:grid-cols-3">
            {islandOptions.map((option) => (
              <button
                key={option.id}
                type="button"
                className={`choice-card ${islandMode === option.id ? "is-selected" : ""}`}
                onClick={() => onIslandMode(option.id)}
              >
                <span className="choice-dot" />
                <span className="min-w-0 flex-1 text-left">
                  <span className="block text-[11.5px] text-slate-100">{option.title}</span>
                  <span className="mt-1 block text-[10px] leading-relaxed text-slate-500">
                    {option.hint}
                  </span>
                </span>
              </button>
            ))}
          </div>
        </section>
      </div>
    </div>
  );
}
