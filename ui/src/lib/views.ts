import type { IconName } from "../components/Icon";

export type ViewId = "dialogue" | "sound" | "reminders" | "computer" | "settings";

export interface ViewMeta {
  id: ViewId;
  title: string;
  description: string;
  icon: IconName;
}

export const VIEWS: ViewMeta[] = [
  { id: "dialogue", title: "Диалог", description: "Голос и переписка", icon: "dialogue" },
  { id: "sound", title: "Звук и речь", description: "Микрофон, колонки и голос", icon: "sound" },
  { id: "reminders", title: "Напоминания", description: "Таймеры и заметки", icon: "bell" },
  { id: "computer", title: "Компьютер", description: "Программы, окна и экран", icon: "computer" },
  { id: "settings", title: "Настройки", description: "Сервисы и оформление", icon: "settings" },
];
