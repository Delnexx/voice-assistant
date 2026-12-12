import { useEffect, useState } from "react";
import {
  deleteMemory,
  deleteReminder,
  listMemories,
  listReminders,
  type MemoryItem,
  type ReminderItem,
} from "../lib/ipc";
import { Icon } from "./Icon";
import PageHeader from "./PageHeader";

export default function RemindersView({ refreshKey }: { refreshKey: number }) {
  const [reminders, setReminders] = useState<ReminderItem[]>([]);
  const [memories, setMemories] = useState<MemoryItem[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState("");

  useEffect(() => {
    let active = true;
    setLoading(true);
    setError("");
    Promise.all([listReminders(), listMemories()])
      .then(([nextReminders, nextMemories]) => {
        if (!active) return;
        setReminders(nextReminders);
        setMemories(nextMemories);
      })
      .catch(() => {
        if (active) setError("Не удалось загрузить напоминания и заметки.");
      })
      .finally(() => {
        if (active) setLoading(false);
      });
    return () => {
      active = false;
    };
  }, [refreshKey]);

  const removeReminder = async (id: number) => {
    setReminders((current) => current.filter((item) => item.id !== id));
    try {
      await deleteReminder(id);
    } catch {
      setError("Не удалось удалить напоминание.");
    }
  };

  const removeMemory = async (id: number) => {
    setMemories((current) => current.filter((item) => item.id !== id));
    try {
      await deleteMemory(id);
    } catch {
      setError("Не удалось удалить заметку.");
    }
  };

  return (
    <div className="scrollbar-soft h-full overflow-y-auto px-7 py-6">
      <div className="mx-auto max-w-[900px]">
        <PageHeader
          title="Напоминания"
          description="Таймеры, важные даты и то, что JARVIS запомнил о ваших привычках."
        />

        {error && <div className="notice-banner mb-4">{error}</div>}

        <div className="grid gap-4 lg:grid-cols-2">
          <section className="glass-card min-h-[280px] p-5">
            <div className="mb-4 flex items-center justify-between">
              <div className="flex items-center gap-2.5">
                <span className="section-icon">
                  <Icon name="bell" className="h-[17px] w-[17px]" />
                </span>
                <div>
                  <h2 className="text-[13px] font-medium text-slate-100">Таймеры и напоминания</h2>
                  <p className="text-[10.5px] text-slate-500">
                    {reminders.length > 0 ? `Активных: ${reminders.length}` : "Пока пусто"}
                  </p>
                </div>
              </div>
            </div>

            {loading ? (
              <p className="text-[11px] text-slate-500">Загружаю...</p>
            ) : reminders.length === 0 ? (
              <div className="empty-state">
                <Icon name="bell" className="h-6 w-6 text-slate-600" />
                <p>Скажите «Джарвис, напомни через час позвонить маме» — и напоминание появится здесь.</p>
              </div>
            ) : (
              <ul className="space-y-2">
                {reminders.map((reminder) => (
                  <li key={reminder.id} className="list-row">
                    <span className="list-icon">
                      <Icon name="bell" className="h-[15px] w-[15px]" />
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="block truncate text-[12px] text-slate-200">
                        {reminder.label}
                      </span>
                      <span className="mt-0.5 block text-[10px] text-slate-500">
                        {reminder.display}
                      </span>
                    </span>
                    <button
                      type="button"
                      className="icon-button"
                      onClick={() => void removeReminder(reminder.id)}
                      aria-label="Удалить напоминание"
                      title="Удалить"
                    >
                      <Icon name="trash" className="h-4 w-4" />
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>

          <section className="glass-card min-h-[280px] p-5">
            <div className="mb-4 flex items-center gap-2.5">
              <span className="section-icon">
                <Icon name="spark" className="h-[17px] w-[17px]" />
              </span>
              <div>
                <h2 className="text-[13px] font-medium text-slate-100">Сохранённые заметки</h2>
                <p className="text-[10.5px] text-slate-500">
                  {memories.length > 0 ? `Записей: ${memories.length}` : "Пока пусто"}
                </p>
              </div>
            </div>

            {loading ? (
              <p className="text-[11px] text-slate-500">Загружаю...</p>
            ) : memories.length === 0 ? (
              <div className="empty-state">
                <Icon name="spark" className="h-6 w-6 text-slate-600" />
                <p>JARVIS запомнит важное, если попросить: «запомни, что я люблю зелёный чай».</p>
              </div>
            ) : (
              <ul className="space-y-2">
                {memories.map((memory) => (
                  <li key={memory.id} className="list-row items-start">
                    <span className="list-icon mt-0.5">
                      <Icon name="spark" className="h-[15px] w-[15px]" />
                    </span>
                    <span className="min-w-0 flex-1">
                      <span className="block text-[11.5px] leading-relaxed text-slate-200">
                        {memory.content}
                      </span>
                      <span className="mt-1 block text-[9.5px] uppercase tracking-[0.14em] text-slate-600">
                        сохранено
                      </span>
                    </span>
                    <button
                      type="button"
                      className="icon-button"
                      onClick={() => void removeMemory(memory.id)}
                      aria-label="Удалить заметку"
                      title="Удалить"
                    >
                      <Icon name="trash" className="h-4 w-4" />
                    </button>
                  </li>
                ))}
              </ul>
            )}
          </section>
        </div>
      </div>
    </div>
  );
}
