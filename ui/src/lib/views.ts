import type { IconName } from "../components/Icon";

export type ViewId = "dialogue" | "settings";

export interface ViewMeta {
  id: ViewId;
  title: string;
  description: string;
  icon: IconName;
}

export const VIEWS: ViewMeta[] = [
  { id: "dialogue", title: "Диалог", description: "Голос и переписка", icon: "dialogue" },
  { id: "settings", title: "Настройки", description: "Модели, звук и сервисы", icon: "settings" },
];
